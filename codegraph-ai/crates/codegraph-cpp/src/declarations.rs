// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! type aliases (`typedef`, `using X = …`, alias
//! templates) at namespace and class scope, and bodyless function declarations at namespace scope (prototypes,
//! `extern "C"` declarations), as searchable symbols. They are mapped after every in-file resolution and never
//! enter a name -> node map: no call, reference, inheritance or include targets them. Member declarations already
//! have their own nodes and template prototypes are already extracted by the visitor: neither is collected here.
//! the data members of named classes, with the access
//! label in force, contained by their class (search-only, like the aliases).
use tree_sitter::Node;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclarationKind {
    TypeAlias,
    Prototype,
    /// a data member of a named class, struct or union
    Field,
}

pub(crate) struct Declaration {
    pub kind: DeclarationKind,
    pub name: String,
    /// language qualification of the container (`ns::Class`), empty at file scope
    pub scope: String,
    /// byte range of the enclosing class, struct or union, if any
    pub class_range: Option<(usize, usize)>,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub is_static: bool,
    /// `extern` storage or a linkage specification (`extern "C"`)
    pub is_extern: bool,
    pub linkage: Option<String>,
    /// the type of a field (qualifiers and type specifier); of a `typedef` of a class or
    /// enumeration defined in it, the type the name stands for; empty otherwise
    pub type_annotation: String,
    /// the parameters of an alias template (`kind|name|default|type`)
    pub parameters: Vec<String>,
    /// the conditions of an alias (`conditions` of `evidence.rs`)
    pub conditions: String,
    /// the access label in force for a field, empty otherwise
    pub visibility: &'static str,
}

#[derive(Clone, Default)]
struct Context<'a> {
    scope: String,
    class_range: Option<(usize, usize)>,
    linkage: Option<String>,
    /// (B): the lexical namespaces of a source whose parse has errors
    lexical: Option<&'a crate::macro_scope::LexicalNamespaces>,
}

impl Context<'_> {
    fn nested(&self, name: &str) -> String {
        let name = name.trim_start_matches("::");
        if self.scope.is_empty() {
            name.to_owned()
        } else {
            format!("{}::{name}", self.scope)
        }
    }
}

fn text(n: Node<'_>, s: &[u8]) -> String {
    n.utf8_text(s).unwrap_or("").to_owned()
}

fn signature(n: Node<'_>, s: &[u8]) -> String {
    text(n, s).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The declared name of a `typedef` declarator (`Alias`, `*Ptr`, `(*Callback)(int)`, `Array[4]`).
fn typedef_name(n: Node<'_>, s: &[u8]) -> Option<String> {
    match n.kind() {
        "type_identifier" | "primitive_type" => Some(text(n, s)),
        "pointer_declarator" | "reference_declarator" | "array_declarator" | "function_declarator"
        | "parenthesized_declarator" | "attributed_declarator" => {
            if let Some(inner) = n.child_by_field_name("declarator") {
                return typedef_name(inner, s);
            }
            let mut c = n.walk();
            let found = n.named_children(&mut c).find_map(|x| typedef_name(x, s));
            found
        }
        _ => None,
    }
}

/// The function name of a prototype declarator: a `function_declarator` naming an identifier or an operator,
/// possibly under pointer or reference return declarators. A function pointer variable is not a prototype.
fn prototype_name(n: Node<'_>, s: &[u8]) -> Option<String> {
    match n.kind() {
        "function_declarator" => n
            .child_by_field_name("declarator")
            .filter(|d| matches!(d.kind(), "identifier" | "operator_name"))
            .map(|d| text(d, s)),
        "pointer_declarator" | "reference_declarator" | "attributed_declarator" => {
            if let Some(inner) = n.child_by_field_name("declarator") {
                return prototype_name(inner, s);
            }
            let mut c = n.walk();
            let found = n.named_children(&mut c).find_map(|x| prototype_name(x, s));
            found
        }
        _ => None,
    }
}

fn has_storage(n: Node<'_>, s: &[u8], class: &str) -> bool {
    let mut c = n.walk();
    let found = n
        .children(&mut c)
        .any(|x| x.kind() == "storage_class_specifier" && x.utf8_text(s).is_ok_and(|t| t == class));
    found
}

/// Namespace- and class-scope declarations of the original source (function bodies are never entered).
/// (B): with `lexical` (a parse with errors), the namespace-scope declarations are qualified by
/// the lexical namespaces instead of the parse tree's.
pub(crate) fn collect(
    root: Node<'_>,
    s: &[u8],
    lexical: Option<&crate::macro_scope::LexicalNamespaces>,
) -> Vec<Declaration> {
    let mut out = Vec::new();
    walk(root, s, &Context { lexical, ..Context::default() }, &mut out);
    out
}

fn alias(n: Node<'_>, name: String, s: &[u8], cx: &Context, out: &mut Vec<Declaration>) {
    out.push(Declaration {
        kind: DeclarationKind::TypeAlias,
        name,
        scope: cx.scope.clone(),
        class_range: cx.class_range,
        line_start: n.start_position().row + 1,
        line_end: n.end_position().row + 1,
        signature: signature(n, s),
        is_static: false,
        is_extern: false,
        linkage: None,
        type_annotation: String::new(),
        parameters: crate::evidence::template_parameters_written(n, s),
        conditions: crate::evidence::conditions(n, s),
        visibility: "",
    });
}

/// what the declarator `d` of `typedef struct X {…} A, *B;` names: the class (`X`, `_anonymous@byte` as the visitor
/// names it) and its pointers. None for a type written elsewhere, whose text is in the signature, and for arrays and functions.
fn defined_in_typedef(n: Node<'_>, d: Node<'_>, s: &[u8]) -> Option<String> {
    let t = n.child_by_field_name("type")?;
    if !matches!(t.kind(), "class_specifier" | "struct_specifier" | "union_specifier") || t.child_by_field_name("body").is_none() {
        // (`typedef A B, *C;`: the pointers of each name)
        let mut c = n.walk();
        if n.children_by_field_name("declarator", &mut c).count() < 2 {
            return None;
        }
    }
    let name = match (t.kind(), t.child_by_field_name("name")) {
        ("class_specifier" | "struct_specifier" | "union_specifier", Some(name)) => text(name, s),
        ("class_specifier" | "struct_specifier" | "union_specifier", None) => format!("_anonymous@{}", t.start_byte()),
        _ => signature(t, s),
    };
    let (mut d, mut pointers) = (d, 0);
    while d.kind() == "pointer_declarator" {
        pointers += 1;
        d = d.child_by_field_name("declarator")?;
    }
    matches!(d.kind(), "type_identifier" | "primitive_type").then(|| format!("{name}{}", "*".repeat(pointers)))
}

fn type_aliases(n: Node<'_>, s: &[u8], cx: &Context, out: &mut Vec<Declaration>) {
    match n.kind() {
        "type_definition" => {
            let mut c = n.walk();
            for d in n.children_by_field_name("declarator", &mut c) {
                if let Some(name) = typedef_name(d, s) {
                    alias(n, name, s, cx, out);
                    if let (Some(target), Some(last)) = (defined_in_typedef(n, d, s), out.last_mut()) {
                        last.type_annotation = target;
                    }
                }
            }
        }
        "alias_declaration" => {
            if let Some(name) = n.child_by_field_name("name") {
                alias(n, text(name, s), s, cx, out);
            }
        }
        _ => {}
    }
}

fn class(n: Node<'_>, s: &[u8], cx: &Context, out: &mut Vec<Declaration>) {
    let (Some(name), Some(body)) = (n.child_by_field_name("name"), n.child_by_field_name("body")) else {
        return;
    };
    let inner = Context {
        scope: cx.nested(&text(name, s)),
        class_range: Some((n.start_byte(), n.end_byte())),
        linkage: None,
        lexical: cx.lexical,
    };
    // `class` members are private until a label, `struct`/`union` members public
    let mut access = if n.kind() == "class_specifier" { "private" } else { "public" };
    member_scope(body, s, &inner, &mut access, out);
}

/// A class body: aliases, nested classes (directly or as the type of a member declaration), alias templates and
/// data members under the access label in force.
fn member_scope(body: Node<'_>, s: &[u8], cx: &Context, access: &mut &'static str, out: &mut Vec<Declaration>) {
    let mut c = body.walk();
    for x in body.named_children(&mut c) {
        match x.kind() {
            "access_specifier" => {
                *access = match text(x, s).trim_end_matches(':').trim() {
                    "public" => "public",
                    "protected" => "protected",
                    _ => "private",
                };
            }
            "type_definition" | "alias_declaration" => type_aliases(x, s, cx, out),
            "class_specifier" | "struct_specifier" | "union_specifier" => class(x, s, cx, out),
            "field_declaration" => {
                if let Some(t) = x.child_by_field_name("type") {
                    if matches!(t.kind(), "class_specifier" | "struct_specifier" | "union_specifier") {
                        class(t, s, cx, out);
                    }
                }
                fields(x, s, cx, access, out);
            }
            "template_declaration" => template(x, s, cx, out),
            k if k.starts_with("preproc_") => member_scope(x, s, cx, access, out),
            _ => {}
        }
    }
}

/// a declarator of a member function (the visitor's methods): a function declarator naming
/// something other than a parenthesized declarator, or a conversion function.
fn is_method_declarator(n: Node<'_>) -> bool {
    if n.kind() == "operator_cast" {
        return true;
    }
    if n.kind() == "function_declarator" && n.child_by_field_name("declarator").is_some_and(|d| d.kind() != "parenthesized_declarator") {
        return true;
    }
    let mut c = n.walk();
    let found = n.named_children(&mut c).any(is_method_declarator);
    found
}

/// the name a data member declarator declares (`x`, `*p`, `&r`, `a[4]`, `(*callback)(int)`).
fn field_name(n: Node<'_>, s: &[u8]) -> Option<String> {
    match n.kind() {
        "field_identifier" | "identifier" => Some(text(n, s)),
        "pointer_declarator" | "reference_declarator" | "array_declarator" | "parenthesized_declarator"
        | "attributed_declarator" | "function_declarator" => {
            if let Some(inner) = n.child_by_field_name("declarator") {
                return field_name(inner, s);
            }
            let mut c = n.walk();
            let found = n
                .named_children(&mut c)
                .filter(|x| !matches!(x.kind(), "parameter_list" | "attribute_declaration" | "type_qualifier"))
                .find_map(|x| field_name(x, s));
            found
        }
        _ => None,
    }
}

/// a pointer-to-member data member (`T C::*name;`, `T ns::C::*name;`), which the grammar
/// reads as a bit field `C : :*name` (declarator `C`, an `ERROR` holding `:`, a `bitfield_clause`): the declared name
/// when the source from the declarator to the end of the clause is exactly `S1::…::Sn::*name` without spaces.
fn member_pointer_name(d: Node<'_>, s: &[u8]) -> Option<String> {
    if !matches!(d.kind(), "field_identifier" | "identifier") {
        return None;
    }
    let error = d.next_sibling().filter(|e| e.kind() == "ERROR" && text(*e, s).trim() == ":")?;
    let clause = error.next_sibling().filter(|c| c.kind() == "bitfield_clause")?;
    let written: String = s.get(d.start_byte()..clause.end_byte()).map(String::from_utf8_lossy)?.split_whitespace().collect();
    let (scope, name) = written.rsplit_once("::*")?;
    let identifier = |t: &str| {
        t.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    (identifier(name) && scope.split("::").all(identifier)).then(|| name.to_owned())
}

/// the data members of a member declaration (methods are the visitor's).
fn fields(n: Node<'_>, s: &[u8], cx: &Context, access: &str, out: &mut Vec<Declaration>) {
    let type_node = n.child_by_field_name("type");
    let mut c = n.walk();
    let type_annotation = n
        .children(&mut c)
        .filter(|x| x.kind() == "type_qualifier" || type_node.is_some_and(|t| t.id() == x.id()))
        .map(|x| signature(x, s))
        .collect::<Vec<_>>()
        .join(" ");
    let visibility = match access {
        "public" => "public",
        "protected" => "protected",
        _ => "private",
    };
    let mut full = signature(n, s);
    if full.len() > 300 {
        let mut end = 300;
        while !full.is_char_boundary(end) {
            end -= 1;
        }
        full.truncate(end);
    }
    let mut c = n.walk();
    for d in n.children_by_field_name("declarator", &mut c) {
        if is_method_declarator(d) {
            continue;
        }
        let Some(name) = member_pointer_name(d, s).or_else(|| field_name(d, s)) else { continue };
        out.push(Declaration {
            kind: DeclarationKind::Field,
            name,
            scope: cx.scope.clone(),
            class_range: cx.class_range,
            line_start: n.start_position().row + 1,
            line_end: n.end_position().row + 1,
            signature: full.clone(),
            is_static: has_storage(n, s, "static"),
            is_extern: false,
            linkage: None,
            type_annotation: type_annotation.clone(),
            // `struct {…} name;`: the class defined there
            parameters: type_node.and_then(|t| crate::evidence::defined_class(t, s)).into_iter().collect(),
            conditions: String::new(),
            visibility,
        });
    }
}

/// A template: alias templates and class templates only (template prototypes have visitor nodes already).
fn template(n: Node<'_>, s: &[u8], cx: &Context, out: &mut Vec<Declaration>) {
    let mut c = n.walk();
    for x in n.named_children(&mut c) {
        match x.kind() {
            "alias_declaration" => type_aliases(x, s, cx, out),
            "class_specifier" | "struct_specifier" | "union_specifier" => class(x, s, cx, out),
            _ => {}
        }
    }
}

fn walk(n: Node<'_>, s: &[u8], cx: &Context, out: &mut Vec<Declaration>) {
    // (B): a namespace-scope declaration of a parse with errors takes the lexical namespace
    let relexed;
    let cx = match (cx.class_range, cx.lexical) {
        (None, Some(lexical)) => {
            relexed = Context { scope: lexical.at(n.start_byte()).to_owned(), ..cx.clone() };
            &relexed
        }
        _ => cx,
    };
    match n.kind() {
        "function_definition" | "compound_statement" | "lambda_expression" => {}
        "namespace_definition" => {
            let inner = Context {
                scope: n.child_by_field_name("name").map(|name| cx.nested(&text(name, s))).unwrap_or_else(|| cx.scope.clone()),
                class_range: None,
                linkage: None,
                lexical: cx.lexical,
            };
            if let Some(body) = n.child_by_field_name("body") {
                walk(body, s, &inner, out);
            }
        }
        "linkage_specification" => {
            let inner = Context {
                linkage: n.child_by_field_name("value").map(|v| text(v, s).trim_matches('"').to_owned()),
                ..cx.clone()
            };
            if let Some(body) = n.child_by_field_name("body") {
                walk(body, s, &inner, out);
            }
        }
        "class_specifier" | "struct_specifier" | "union_specifier" => class(n, s, cx, out),
        "template_declaration" => template(n, s, cx, out),
        "type_definition" | "alias_declaration" => {
            type_aliases(n, s, cx, out);
            // `typedef struct Tag { … } Name;`: the struct body may declare aliases of its own
            if let Some(t) = n.child_by_field_name("type") {
                walk(t, s, cx, out);
            }
        }
        "declaration" => {
            let mut c = n.walk();
            for d in n.children_by_field_name("declarator", &mut c) {
                if let Some(name) = prototype_name(d, s) {
                    let is_extern = cx.linkage.is_some() || has_storage(n, s, "extern");
                    out.push(Declaration {
                        kind: DeclarationKind::Prototype,
                        name,
                        scope: cx.scope.clone(),
                        class_range: None,
                        line_start: n.start_position().row + 1,
                        line_end: n.end_position().row + 1,
                        signature: signature(n, s),
                        is_static: has_storage(n, s, "static"),
                        is_extern,
                        linkage: cx.linkage.clone(),
                        type_annotation: String::new(),
                        parameters: Vec::new(),
                        conditions: String::new(),
                        visibility: "",
                    });
                }
            }
            if let Some(t) = n.child_by_field_name("type") {
                walk(t, s, cx, out);
            }
        }
        _ => {
            let mut c = n.walk();
            for x in n.named_children(&mut c) {
                walk(x, s, cx, out);
            }
        }
    }
}

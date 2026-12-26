// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Dart. A type name is looked up in the library of the file (the file and its parts), then in the
//! namespaces its imports bring (`show`, `hide`, `as`, re-exports); a `package:` URI is the `lib/` directory of the
//! repository package of that name. Instance members win over extensions, and a type test narrows a local.
use crate::outside_names;
use super::*;

pub(super) struct Dart;

const TYPES: &[&str] = &["class_declaration", "mixin_declaration", "enum_declaration", "extension_declaration", "extension_type_declaration"];
const LIBRARY: &[&str] = &["Future", "FutureOr", "List", "Iterable", "Set", "Queue", "Stream", "Map"];
const CLOSURES: &[&str] = &["map", "forEach", "where", "any", "every", "expand", "firstWhere", "lastWhere", "singleWhere", "skipWhile", "takeWhile", "removeWhere", "retainWhere", "indexWhere"];

fn type_child(node: Node) -> Option<Node> {
    child_of_kind(node, &["type"])
}

fn identifiers(node: Node, src: &Source) -> Vec<String> {
    names_in(node, src, &["identifier"])
}

/// A signature below a declaration.
fn signature(node: Node) -> Option<Node> {
    named_children(node).into_iter().find_map(|c| match c.kind() {
        "method_signature" => signature(c),
        k if k.ends_with("_signature") => Some(c),
        _ => None,
    })
}

/// The tests `x is T` / `x is! T` of a condition: (name, type, positive).
fn tests<'t>(node: Node<'t>, src: &Source<'t>) -> Vec<(String, Node<'t>, bool)> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.kind() == "type_test_expression" {
            if let (Some(name), Some(test)) = (n.named_child(0).filter(|c| c.kind() == "identifier"), child_of_kind(n, &["type_test"])) {
                if let Some(ty) = type_child(test) {
                    out.push((text(name, src).to_owned(), ty, !text(test, src).contains('!')));
                }
            }
        }
        if n.kind() != "function_expression" {
            stack.extend(named_children(n));
        }
    }
    out
}

/// The names a condition narrows: typed when it is one positive test, unknown otherwise.
fn narrowed<'t>(condition: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
    let mut condition = condition;
    while let Some(inner) = condition.named_child(0).filter(|_| condition.kind() == "parenthesized_expression") {
        condition = inner;
    }
    let plain = condition.kind() == "type_test_expression";
    tests(condition, src).into_iter().map(|(name, ty, positive)| Bind {
        name,
        how: if plain && positive { How::Typed(text(ty, src).to_owned(), ty) } else { How::Opaque },
    }).collect()
}

/// The names of a record pattern by position, from a value or (`each`) from the elements of a collection.
fn components<'t>(pattern: Node<'t>, value: Node<'t>, each: bool, src: &Source<'t>) -> Vec<Bind<'t>> {
    if pattern.kind() != "record_pattern" || has_token(pattern, ":") || child_of_kind(pattern, &["label"]).is_some() {
        return identifiers(pattern, src).into_iter().map(|name| Bind { name, how: How::Opaque }).collect();
    }
    named_children(pattern).into_iter().enumerate().flat_map(|(i, p)| {
        let plain = matches!(p.kind(), "constant_pattern" | "variable_pattern" | "identifier") && type_child(p).is_none();
        let names = identifiers(p, src);
        let one = names.len() == 1;
        names.into_iter().map(move |name| Bind { name, how: if plain && one { How::Component(value, i, each) } else { How::Opaque } }).collect::<Vec<_>>()
    }).collect()
}

/// The parameters of a closure; one without a type is known from the call that takes the closure.
fn closure_binds<'t>(closure: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
    let Some(list) = child_of_kind(closure, &["formal_parameter_list"]) else { return Vec::new() };
    let untyped: Vec<String> = named_children(list).into_iter().map(|p| if p.kind() == "formal_parameter" && p.child_by_field_name("name").is_none() && p.named_child_count() == 1 { text(p, src).trim().to_owned() } else { String::new() }).collect();
    parameters(list, src).into_iter().map(|b| match untyped.iter().position(|n| *n == b.name) {
        Some(i) => Bind { how: How::Parameter(closure, i), ..b },
        None => b,
    }).collect()
}

/// `(e) => a + e.m()`: the grammar gives `.m()` the whole closure, the language its last operand.
fn tail(node: Node) -> Node {
    let mut n = node;
    if n.kind() == "function_expression" {
        match child_of_kind(n, &["function_expression_body"]).and_then(|b| b.named_child(0)).filter(|b| b.kind() != "block") {
            Some(body) => n = body,
            None => return n,
        }
        while matches!(n.kind(), "additive_expression" | "multiplicative_expression" | "equality_expression" | "relational_expression" | "logical_and_expression"
            | "logical_or_expression" | "if_null_expression" | "conditional_expression" | "unary_expression" | "bitwise_and_expression" | "bitwise_or_expression" | "shift_expression") {
            match named_children(n).pop() {
                Some(last) => n = last,
                None => break,
            }
        }
        return tail(n);
    }
    n
}

/// `(e) => k.map(f(e))`: the grammar ends the closure at `k` and gives the rest of its body as members and calls of it.
fn leading_closure(node: Node) -> Option<Node> {
    let mut n = node;
    while let Some(first) = n.named_child(0).filter(|f| f.start_byte() == node.start_byte()) {
        if first.kind() == "function_expression" {
            return child_of_kind(first, &["function_expression_body"]).filter(|b| b.named_child(0).is_some_and(|b| b.kind() != "block")).map(|_| first);
        }
        n = first;
    }
    None
}

fn parameters<'t>(list: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
    let mut out = Vec::new();
    let mut stack = named_children(list);
    while let Some(p) = stack.pop() {
        match p.kind() {
            "optional_formal_parameters" => stack.extend(named_children(p)),
            "formal_parameter" => {
                let name = p.child_by_field_name("name").filter(|n| n.kind() == "identifier");
                // a function-typed parameter (`void cb(int a)`) has no class
                let plain = child_of_kind(p, &["formal_parameter_list"]).is_none();
                match (name, type_child(p)) {
                    (Some(n), Some(t)) if plain => out.push(Bind { name: text(n, src).to_owned(), how: How::Typed(text(t, src).to_owned(), t) }),
                    _ => out.extend(identifiers(p, src).into_iter().map(|name| Bind { name, how: How::Opaque })),
                }
            }
            _ => {}
        }
    }
    out
}

/// The value a name is given is a closure, whatever its body gives.
fn is_closure(value: Node) -> bool {
    value.kind() == "function_expression" || leading_closure(value).is_some()
}

/// The variables of a declaration: `T a = x, b;`, `final a = x;`.
fn variables<'t>(node: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
    let mut out = Vec::new();
    let ty = type_child(node);
    let mut one = |n: Node<'t>| {
        let Some(name) = n.child_by_field_name("name") else { return };
        let how = match (ty, n.child_by_field_name("value")) {
            (Some(t), _) => How::Typed(text(t, src).to_owned(), t),
            (None, Some(v)) if !is_closure(v) => How::Init(v),
            _ => How::Opaque,
        };
        out.push(Bind { name: text(name, src).to_owned(), how });
    };
    if node.kind() == "initialized_variable_definition" {
        one(node);
    }
    for c in named_children(node) {
        match c.kind() {
            "initialized_identifier_list" | "static_final_declaration_list" => named_children(c).into_iter().for_each(&mut one),
            "initialized_identifier" => one(c),
            _ => {}
        }
    }
    out
}

/// A name that starts with `_` belongs to its library.
fn visibility(name: &str) -> Vis {
    if name.starts_with('_') { Vis::File } else { Vis::Public }
}

/// The code assigns this name.
fn assigns(code: Node, name: &str, src: &Source) -> bool {
    let mut stack = vec![code];
    while let Some(n) = stack.pop() {
        let left = match n.kind() {
            "assignment_expression" => n.child_by_field_name("left"),
            "pattern_assignment" => n.named_child(0),
            _ => None,
        };
        if left.is_some_and(|l| text(l, src) == name || n.kind() == "pattern_assignment" && identifiers(l, src).iter().any(|x| x == name)) {
            return true;
        }
        stack.extend(named_children(n));
    }
    false
}

impl Dart {
    fn member(&self, node: Node, src: &Source, d: &mut TypeDecl) {
        let Some(s) = signature(node) else {
            d.fields.extend(variables(node, src).into_iter().map(|b| {
                let (ty, init) = match b.how {
                    How::Typed(ty, _) => (Some(ty), None),
                    How::Init(v) => (None, Some(init_of(self, v, src))),
                    _ => (None, None),
                };
                Field { vis: visibility(&b.name), name: b.name, ty, init, ..Field::default() }
            }));
            return;
        };
        if s.kind() == "operator_signature" {
            if let Some(op) = s.child_by_field_name("operator") {
                d.methods.push(Method {
                    name: text(op, src).to_owned(),
                    line: line(node),
                    name_line: line(op),
                    arity: Some((0, usize::MAX)),
                    result: s.child_by_field_name("return_type").map(|t| text(t, src).to_owned()),
                    has_body: node.kind() == "method_declaration",
                    ..Method::default()
                });
            }
            return;
        }
        let mut cursor = s.walk();
        let names: Vec<Node> = s.children_by_field_name("name", &mut cursor).filter(|n| n.kind() == "identifier").collect();
        let Some(name) = names.last().copied() else { return };
        let result = s.child_by_field_name("return_type").map(|t| text(t, src).to_owned());
        let is_static = has_token(node, "static") || child_of_kind(node, &["method_signature"]).is_some_and(|m| has_token(m, "static"));
        match s.kind() {
            "getter_signature" => d.fields.push(Field { name: text(name, src).to_owned(), ty: result, init: None, vis: visibility(text(name, src)), ..Field::default() }),
            "setter_signature" | "operator_signature" => {}
            kind => d.methods.push(Method {
                name: text(name, src).to_owned(),
                line: line(node),
                name_line: line(name),
                arity: Some((0, usize::MAX)),
                // `m() => T();` without a written result
                value: node.child_by_field_name("body").and_then(|b| b.named_child(0)).filter(|b| b.kind() != "block" && !is_closure(*b)).map(|b| init_of(self, b, src)),
                result,
                params: type_parameters(s, src),
                is_static,
                has_body: node.kind() == "method_declaration",
                is_ctor: kind.contains("constructor"),
                vis: visibility(text(name, src)),
                ..Method::default()
            }),
        }
    }

    fn declaration(&self, node: Node, src: &Source) -> Option<TypeDecl> {
        let extension = node.kind() == "extension_declaration";
        let target = node.child_by_field_name("class").map(|t| text(t, src).split('<').next().unwrap_or("").trim().to_owned());
        let name = match child_of_kind(node, &["mixin_application_class"]) {
            Some(m) => child_of_kind(m, &["identifier"])?,
            None if extension => node.child_by_field_name("class")?,
            None => node.child_by_field_name("name").map(|n| child_of_kind(n, &["identifier"]).unwrap_or(n))?,
        };
        let written = if extension { target? } else { text(name, src).to_owned() };
        let mut d = TypeDecl {
            name: last_segment(&written).to_owned(),
            fqn: written,
            kind: if extension { Kind::Extension } else { Kind::Class },
            start: node.start_byte(),
            line: line(node),
            name_line: line(name),
            params: type_parameters(node, src),
            // an extension of a type with arguments holds only for some of them
            constrained: extension && node.child_by_field_name("class").is_some_and(|t| text(t, src).contains('<')),
            ..TypeDecl::default()
        };
        let mut supers = |n: Node| d.supers.extend(named_children(n).into_iter().filter(|c| c.kind() == "type").map(|t| text(t, src).to_owned()).take(if n.kind() == "superclass" { 1 } else { usize::MAX }));
        if let Some(s) = node.child_by_field_name("superclass") {
            supers(s);
        }
        let superclasses = d.supers.len();
        let mut supers = |n: Node| d.supers.extend(named_children(n).into_iter().filter(|c| c.kind() == "type").map(|t| text(t, src).to_owned()));
        if let Some(i) = node.child_by_field_name("interfaces") {
            supers(i);
        }
        let application = child_of_kind(node, &["mixin_application_class"]).and_then(|m| child_of_kind(m, &["mixin_application"]));
        d.superclasses = superclasses;
        if let Some(a) = application {
            d.supers.extend(type_child(a).map(|t| text(t, src).to_owned()));
            d.superclasses = d.supers.len();
        }
        // the last mixin wins
        let mixins = child_of_kind(node, &["mixins"]).or_else(|| node.child_by_field_name("superclass").and_then(|s| child_of_kind(s, &["mixins"])))
            .or_else(|| application.and_then(|a| child_of_kind(a, &["mixins"])));
        d.mixins = mixins.map(named_children).unwrap_or_default().into_iter().rev().filter(|c| c.kind() == "type").map(|t| text(t, src).to_owned()).collect();
        // `mixin M on B`: the members of `B`
        if node.kind() == "mixin_declaration" {
            d.supers.splice(0..0, named_children(node).into_iter().filter(|c| c.kind() == "type").map(|t| text(t, src).to_owned()));
            d.superclasses = d.supers.len();
        }
        for m in node.child_by_field_name("body").map(named_children).unwrap_or_default() {
            match m.kind() {
                "class_member" => {
                    if let Some(inner) = child_of_kind(m, &["declaration", "method_declaration"]) {
                        self.member(inner, src, &mut d);
                    }
                }
                "enum_constant" => {
                    if let Some(n) = m.child_by_field_name("name") {
                        d.fields.push(Field { name: text(n, src).to_owned(), ty: Some(d.name.clone()), ..Field::default() });
                    }
                }
                _ => {}
            }
        }
        Some(d)
    }
}

fn normalize(dir: &str, uri: &str) -> String {
    let mut parts: Vec<&str> = dir.split('/').collect();
    for p in uri.split('/') {
        match p {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// The repository file a directive of `path` names.
fn target(ws: &Workspace, path: &str, uri: &str) -> Option<String> {
    if let Some(rest) = uri.strip_prefix("package:") {
        let (package, file) = rest.split_once('/')?;
        let suffix = format!("/lib/{file}");
        let found: Vec<&String> = ws.files.iter().filter(|f| f.strip_suffix(suffix.as_str()).is_some_and(|root| {
            std::fs::read_to_string(format!("{root}/pubspec.yaml"))
                .is_ok_and(|y| y.lines().find_map(|l| l.strip_prefix("name:")).is_some_and(|n| n.split('#').next().unwrap_or("").trim().trim_matches(['"', '\'']) == package))
        })).collect();
        let [one] = found[..] else { return None };
        return Some(one.clone());
    }
    if uri.contains(':') || uri.is_empty() {
        return None;
    }
    let full = normalize(path.rsplit_once('/').map_or("", |(d, _)| d), uri);
    ws.files.contains(&full).then_some(full)
}

type Decls = Vec<(Rc<Unit>, usize)>;

/// The files of the library a file belongs to; `None` when a part or its library is not in the repository.
fn library(ws: &Workspace, unit: &Rc<Unit>) -> Vec<Rc<Unit>> {
    let head = match unit.packages.first() {
        Some(of) => match target(ws, &unit.path, of).and_then(|p| ws.unit(&p)) {
            Some(u) => u,
            None => return vec![unit.clone()],
        },
        None => unit.clone(),
    };
    let mut out = vec![head.clone()];
    out.extend(head.imports.iter().filter(|i| i.part).filter_map(|i| target(ws, &head.path, &i.path)).filter_map(|p| ws.unit(&p)));
    out
}

fn named(units: &[Rc<Unit>], name: &str) -> Decls {
    units.iter().flat_map(|u| u.types.iter().enumerate().filter(|(_, d)| d.kind != Kind::Extension && d.fqn == name).map(|(i, _)| (u.clone(), i))).collect()
}

fn visible(i: &Import, name: &str) -> bool {
    (i.show.is_empty() || i.show.iter().any(|s| s == name)) && !i.hide.iter().any(|h| h == name)
}

/// The declarations a library exports under a name.
fn exported(ws: &Workspace, path: &str, name: &str, seen: &mut HashSet<String>) -> Decls {
    if name.starts_with('_') || !seen.insert(path.to_owned()) {
        return Vec::new();
    }
    let Some(unit) = ws.unit(path) else { return Vec::new() };
    let mut out = named(&library(ws, &unit), name);
    for e in unit.imports.iter().filter(|i| i.export && visible(i, name)) {
        if let Some(t) = target(ws, path, &e.path) {
            out.extend(exported(ws, &t, name, seen));
        }
    }
    out
}

/// The files an import brings a name from: the library and the ones it exports.
fn exporting(ws: &Workspace, path: &str, name: &str, out: &mut Vec<String>) {
    if name.starts_with('_') || out.iter().any(|p| p == path) {
        return;
    }
    out.push(path.to_owned());
    let Some(unit) = ws.unit(path) else { return };
    out.extend(library(ws, &unit).iter().map(|u| u.path.clone()).filter(|p| p != path).collect::<Vec<_>>());
    for e in unit.imports.iter().filter(|i| i.export && visible(i, name)) {
        if let Some(t) = target(ws, path, &e.path) {
            exporting(ws, &t, name, out);
        }
    }
}

fn declaration_of(ws: &Workspace, name: &str, unit: &Rc<Unit>) -> Option<(Rc<Unit>, usize)> {
    let units = library(ws, unit);
    let (prefix, simple) = match name.split_once('.') {
        Some((p, n)) => (Some(p), n),
        None => (None, name),
    };
    if units.iter().any(|u| u.opaque_types.contains(simple)) {
        return None;
    }
    if prefix.is_none() {
        let mut own = named(&units, simple);
        if !own.is_empty() {
            return if own.len() == 1 { own.pop() } else { None };
        }
    }
    let mut out: Decls = Vec::new();
    for i in units[0].imports.iter().filter(|i| !i.export && !i.part && i.alias.as_deref() == prefix && visible(i, simple)) {
        if let Some(t) = target(ws, &units[0].path, &i.path) {
            for (u, k) in exported(ws, &t, simple, &mut HashSet::new()) {
                if !out.iter().any(|(v, l)| Rc::ptr_eq(v, &u) && *l == k) {
                    out.push((u, k));
                }
            }
        }
    }
    if out.len() == 1 { out.pop() } else { None }
}

impl Syntax for Dart {
    fn function_value<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Option<Call<'t>> {
        let parent = src.parent(node)?;
        let stands = match parent.kind() {
            "arguments" | "list_literal" | "conditional_expression" => true,
            "named_argument" => node.kind() != "label",
            "initialized_variable_definition" | "assignment_expression" | "static_final_declaration" => matches!(parent.child_by_field_name("value").or_else(|| parent.child_by_field_name("right")), Some(v) if v == node),
            _ => false,
        };
        match self.expr(node, src) {
            Ex::Name(name) if stands => Some(Call { receiver: None, name, args: Args::default() }),
            Ex::OwnField(name) if stands => Some(Call { receiver: Some(Receiver::This), name, args: Args::default() }),
            Ex::Field(o, name) if stands => Some(Call { receiver: Some(Receiver::Node(o)), name, args: Args::default() }),
            _ => None,
        }
    }

    fn language(&self) -> &'static str {
        "dart"
    }

    fn grammar(&self) -> Language {
        codegraph_dart::tree_sitter_language()
    }

    fn type_kinds(&self) -> &'static [&'static str] {
        TYPES
    }

    fn overloads(&self) -> bool {
        false
    }

    fn extensions_last(&self) -> bool {
        true
    }

    fn lexical_first(&self) -> bool {
        true
    }

    fn may_declare(&self, written: &str, member: &str) -> bool {
        written != "Object" && outside_names::declares("dart", written, member)
    }

    fn universal(&self, written: &str) -> bool {
        written == "Object"
    }

    fn same_library(&self, ws: &Workspace, a: &Unit, b: &Unit) -> bool {
        let head = |u: &Unit| u.packages.first().and_then(|of| target(ws, &u.path, of)).unwrap_or_else(|| u.path.clone());
        a.path == b.path || head(a) == head(b)
    }

    fn closure_arity<'t>(&self, closure: Node<'t>, _src: &Source<'t>) -> usize {
        child_of_kind(closure, &["formal_parameter_list"]).map_or(0, |l| l.named_child_count() as usize)
    }

    fn unit(&self, root: Node, src: &Source, _path: &str) -> Unit {
        let mut unit = Unit::default();
        let uri = |n: Node| -> String {
            // a conditional import depends on the platform: its names are not provable
            if text(n, src).contains(" if ") || text(n, src).contains(" if(") {
                return String::new();
            }
            names_in(n, src, &["string_literal"]).first().map(|s| s.trim().trim_matches(['"', '\'']).to_owned()).unwrap_or_default()
        };
        for n in named_children(root) {
            match n.kind() {
                "import_or_export" => {
                    let directive = n.named_child(0).unwrap_or(n);
                    let mut import = Import { path: uri(n), export: directive.kind() == "library_export", ..Import::default() };
                    let spec = child_of_kind(directive, &["import_specification"]).unwrap_or(directive);
                    import.alias = spec.child_by_field_name("alias").map(|a| text(a, src).to_owned());
                    for c in named_children(spec).into_iter().filter(|c| c.kind() == "combinator") {
                        let names = identifiers(c, src);
                        if text(c, src).trim_start().starts_with("show") { import.show.extend(names) } else { import.hide.extend(names) }
                    }
                    unit.imports.push(import);
                }
                "part_directive" => unit.imports.push(Import { path: uri(n), part: true, ..Import::default() }),
                "part_of_directive" => unit.packages.push(uri(n)),
                // `typedef A = B;`: another name of `B`; a function type or one with parameters stands for nothing
                "type_alias" => {
                    let name = child_of_kind(n, &["type_identifier", "identifier"]);
                    let target = type_child(n).filter(|_| child_of_kind(n, &["type_parameters", "formal_parameter_list"]).is_none());
                    if let Some(name) = name {
                        unit.types.push(TypeDecl {
                            name: text(name, src).to_owned(),
                            fqn: text(name, src).to_owned(),
                            kind: Kind::Alias,
                            start: n.start_byte(),
                            line: line(n),
                            name_line: line(name),
                            supers: vec![target.map(|t| text(t, src).to_owned()).unwrap_or_else(|| "?".to_owned())],
                            ..TypeDecl::default()
                        });
                    }
                }
                "top_level_variable_declaration" => unit.globals.extend(variables(n, src).into_iter().map(|b| {
                    let (ty, init) = match b.how {
                        How::Typed(ty, _) => (Some(ty), None),
                        How::Init(v) => (None, Some(init_of(self, v, src))),
                        _ => (None, None),
                    };
                    Field { name: b.name, ty, init, ..Field::default() }
                })),
                "function_declaration" => {
                    if let Some(s) = signature(n) {
                        if let Some(name) = s.child_by_field_name("name") {
                            unit.functions.push(Method {
                                name: text(name, src).to_owned(),
                                result: s.child_by_field_name("return_type").map(|t| text(t, src).to_owned()),
                                params: type_parameters(s, src),
                                line: line(n),
                                name_line: line(name),
                                // a getter is read, not named
                                arity: child_of_kind(s, &["formal_parameter_list"]).map(|p| (0, named_children(p).len())),
                                ..Method::default()
                            });
                        }
                    }
                }
                k if TYPES.contains(&k) => unit.types.extend(self.declaration(n, src)),
                _ => {}
            }
        }
        unit
    }

    fn expr<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Ex<'t> {
        let field = |name: &str| node.child_by_field_name(name);
        let arguments = |n: Node<'t>| -> Args<'t> { Args::count(n.child_by_field_name("arguments").map_or(0, |a| a.named_child_count() as usize)) };
        match node.kind() {
            "identifier" => Ex::Name(text(node, src).to_owned()),
            "this" | "this_expression" => Ex::This,
            "parenthesized_expression" | "unary_expression" => match &named_children(node)[..] {
                [one] if node.kind() == "parenthesized_expression" || one.kind() == "await_expression" => Ex::Same(*one),
                _ => Ex::Other,
            },
            "await_expression" => named_children(node).first().map_or(Ex::Other, |e| Ex::Await(*e)),
            "null_literal" => Ex::Nil,
            "conditional_expression" => match (field("consequence"), field("alternative")) {
                (Some(a), Some(b)) => Ex::Either(vec![a, b]),
                _ => Ex::Other,
            },
            "if_null_expression" => Ex::Either(named_children(node)),
            "record_literal" => {
                let fields = named_children(node);
                if fields.len() > 1 && fields.iter().all(|f| f.kind() == "record_field" && f.named_child_count() == 1) {
                    Ex::Tuple(fields.iter().filter_map(|f| f.named_child(0)).collect())
                } else { Ex::Other }
            }
            "list_literal" => Ex::List("List", named_children(node)),
            "additive_expression" | "multiplicative_expression" => match (node.named_child(0), node.named_child(1), node.child(1)) {
                (Some(l), Some(r), Some(op)) if node.named_child_count() == 2 => Ex::Operator(l, text(op, src).to_owned(), Args::of(vec![r])),
                _ => Ex::Other,
            },
            "null_assertion_expression" => field("value").map_or(Ex::Other, |v| Ex::Unwrap(tail(v))),
            "type_cast_expression" => child_of_kind(node, &["type_cast"]).and_then(type_child).map_or(Ex::Other, |t| Ex::Cast(text(t, src).to_owned())),
            "index_expression" => field("object").map_or(Ex::Other, |o| Ex::Index(tail(o))),
            "member_expression" | "null_aware_member_expression" => {
                let Some(name) = field("property").map(|p| text(p, src).to_owned()) else { return Ex::Other };
                match field("object").filter(|o| o.is_named()) {
                    Some(o) => Ex::Field(tail(o), name),
                    None if has_token(node, "this") => Ex::OwnField(name),
                    None => Ex::Other,
                }
            }
            "new_expression" | "const_object_expression" => {
                let Some(ty) = field("type").map(|t| text(t, src).to_owned()) else { return Ex::Other };
                match field("constructor") {
                    Some(c) => Ex::Call(Call { receiver: Some(Receiver::Type(ty)), name: text(c, src).to_owned(), args: arguments(node) }),
                    None => Ex::New(ty, arguments(node)),
                }
            }
            // `: super(1)`, `: super.named(1)`, `: this(…)`, `: this.named(…)`
            "initializer_list_entry" | "redirection" => {
                let base = has_token(node, "super");
                if !base && !has_token(node, "this") {
                    return Ex::Other;
                }
                Ex::Delegate(base, child_of_kind(node, &["identifier"]).map(|n| text(n, src).to_owned()), arguments(node))
            }
            "cascade_call_expression" => {
                // `r..a()..b()`: the receiver is the expression before the sections
                let receiver = src.parent(node).filter(|p| p.kind() == "cascade_section").and_then(|s| {
                    let mut before = s.prev_named_sibling();
                    while let Some(b) = before.filter(|b| b.kind() == "cascade_section") {
                        before = b.prev_named_sibling();
                    }
                    before
                });
                match (receiver, field("property")) {
                    (Some(r), Some(p)) if p.kind() == "identifier" => Ex::Call(Call { receiver: Some(Receiver::Node(tail(r))), name: text(p, src).to_owned(), args: arguments(node) }),
                    _ => Ex::Other,
                }
            }
            "call_expression" => {
                let Some(mut f) = field("function") else { return Ex::Other };
                if f.kind() == "instantiation_expression" {
                    match f.child_by_field_name("function") {
                        Some(inner) => f = inner,
                        None => return Ex::Other,
                    }
                }
                f = tail(f);
                let args = arguments(node);
                match self.expr(f, src) {
                    Ex::Name(name) => Ex::Call(Call { receiver: None, name, args }),
                    Ex::Field(o, name) => Ex::Call(Call { receiver: Some(Receiver::Node(o)), name, args }),
                    Ex::OwnField(name) => Ex::Call(Call { receiver: Some(Receiver::This), name, args }),
                    Ex::Other if f.kind() == "member_expression" && has_token(f, "super") => match f.child_by_field_name("property") {
                        Some(p) => Ex::Call(Call { receiver: Some(Receiver::Super), name: text(p, src).to_owned(), args }),
                        None => Ex::Other,
                    },
                    _ => Ex::Other,
                }
            }
            _ => Ex::Other,
        }
    }

    fn call_at<'t>(&self, name: Node<'t>, src: &Source<'t>) -> Option<Node<'t>> {
        let mut n = name;
        while let Some(p) = src.parent(n) {
            match p.kind() {
                "cascade_call_expression" | "new_expression" | "const_object_expression" => return Some(p),
                "call_expression" => return (p.child_by_field_name("function")?.id() == n.id()).then_some(p),
                // `T.named(…)` is reported at `T`
                "member_expression" | "null_aware_member_expression" | "instantiation_expression" | "type" => n = p,
                _ => return None,
            }
        }
        None
    }

    fn binds<'t>(&self, parent: Node<'t>, child: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        let mut out = Vec::new();
        let opaque = |node: Node, out: &mut Vec<Bind<'t>>| out.extend(identifiers(node, src).into_iter().map(|name| Bind { name, how: How::Opaque }));
        match parent.kind() {
            "block" | "source_file" | "switch_statement_case" | "switch_statement_default" => {
                let global = parent.kind() == "source_file";
                for s in named_children(parent) {
                    let before = s.end_byte() <= child.start_byte();
                    match s.kind() {
                        "top_level_variable_declaration" if s.id() != child.id() => out.extend(variables(s, src)),
                        "local_variable_declaration" if before => {
                            for d in named_children(s) {
                                if d.kind() == "pattern_variable_declaration" {
                                    if let (Some(p), Some(v)) = (d.named_child(0), named_children(d).into_iter().last().filter(|v| d.named_child(0).is_some_and(|p| p.id() != v.id()))) {
                                        out.extend(components(p, v, false, src));
                                        continue;
                                    }
                                }
                                if d.kind() == "initialized_variable_definition" { out.extend(variables(d, src)) } else { opaque(d, &mut out) }
                            }
                        }
                        "local_function_declaration" if !global => {
                            if let Some(n) = signature(s).and_then(|g| g.child_by_field_name("name")) {
                                out.push(Bind { name: text(n, src).to_owned(), how: How::Function(line(s), true) });
                            }
                        }
                        // `if (x is! T) return;` narrows `x` after it
                        "if_statement" if before => {
                            let body = s.child_by_field_name("consequence").map_or(usize::MAX, |c| c.start_byte());
                            for c in named_children(s).into_iter().filter(|c| c.start_byte() < body) {
                                out.extend(tests(c, src).into_iter().map(|(name, _, _)| Bind { name, how: How::Opaque }));
                            }
                        }
                        k if k.ends_with("_pattern") && before => opaque(s, &mut out),
                        _ => {}
                    }
                }
            }
            "if_statement" | "while_statement" | "conditional_expression" | "logical_and_expression" | "logical_or_expression" | "if_element" => {
                let body = parent.child_by_field_name("consequence").or_else(|| parent.child_by_field_name("body"));
                let first = body.map_or(child.start_byte(), |b| b.start_byte()).min(child.start_byte());
                let in_body = body.is_none_or(|b| b.id() == child.id()) && parent.kind() != "logical_or_expression";
                let conditional = parent.kind() == "conditional_expression";
                for (i, c) in named_children(parent).into_iter().enumerate().filter(|(_, c)| c.end_byte() <= first) {
                    if c.kind() == "variable_pattern" {
                        match (c.child_by_field_name("name"), type_child(c)) {
                            (Some(n), Some(t)) if in_body => out.push(Bind { name: text(n, src).to_owned(), how: How::Typed(text(t, src).to_owned(), t) }),
                            _ => opaque(c, &mut out),
                        }
                    } else if c.kind().ends_with("_pattern") {
                        opaque(c, &mut out);
                    } else if in_body && !conditional || conditional && i == 0 && parent.named_child(1).is_some_and(|t| t.id() == child.id()) {
                        // a value given again in the branch ends the test: the type is the declared one
                        out.extend(narrowed(c, src).into_iter().filter(|b| !matches!(b.how, How::Typed(..)) || !assigns(child, &b.name, src)));
                    } else {
                        out.extend(tests(c, src).into_iter().map(|(name, _, _)| Bind { name, how: How::Opaque }));
                    }
                }
            }
            "for_statement" | "for_element" => {
                if let Some(init) = parent.child_by_field_name("init").filter(|i| i.id() != child.id()) {
                    named_children(init).into_iter().for_each(|d| out.extend(variables(d, src)));
                }
                if let (Some(n), Some(v)) = (parent.child_by_field_name("name"), parent.child_by_field_name("value")) {
                    if v.id() != child.id() {
                        let how = type_child(parent).map_or(How::Element(v), |t| How::Typed(text(t, src).to_owned(), t));
                        out.push(Bind { name: text(n, src).to_owned(), how });
                    }
                }
                named_children(parent).into_iter().filter(|c| c.kind().ends_with("_pattern") || c.kind() == "pattern_variable_declaration").for_each(|c| opaque(c, &mut out));
            }
            // `switch (o) { T n => …, _ => … }`
            "switch_expression_case" => {
                for p in named_children(parent).into_iter().filter(|p| p.kind().ends_with("_pattern") && p.end_byte() <= child.start_byte()) {
                    match (p.child_by_field_name("name"), type_child(p)) {
                        (Some(n), Some(t)) if p.kind() == "variable_pattern" => out.push(Bind { name: text(n, src).to_owned(), how: How::Typed(text(t, src).to_owned(), t) }),
                        _ => opaque(p, &mut out),
                    }
                }
            }
            "try_statement" => {
                if let Some(c) = child.prev_named_sibling().filter(|c| c.kind() == "catch_clause") {
                    opaque(c, &mut out);
                }
            }
            "method_declaration" | "function_declaration" | "local_function_declaration" | "declaration" => {
                if let Some(list) = signature(parent).and_then(|s| child_of_kind(s, &["formal_parameter_list"])) {
                    out.extend(parameters(list, src));
                }
            }
            "function_expression" => {
                out.extend(closure_binds(parent, src));
            }
            _ => {
                if let Some(closure) = leading_closure(parent).filter(|c| c.end_byte() <= child.start_byte()) {
                    out.extend(closure_binds(closure, src));
                }
            }
        }
        out
    }

    fn written(&self, written: &str) -> Option<Written> {
        let t = written.split_whitespace().collect::<Vec<_>>().join(" ");
        let t = ["covariant ", "final ", "late "].iter().fold(t.as_str(), |t, p| t.strip_prefix(p).unwrap_or(t));
        if let Some(inner) = t.strip_prefix('(').and_then(|i| i.strip_suffix(')')).filter(|i| !i.contains(['{', '(']) && i.contains(',')) {
            // a record type; `(A a, B b)`: a name is no part of the type
            let parts = split_top(inner, ',').into_iter().filter(|p| !p.is_empty()).map(|p| {
                let bare = p.rsplit_once(' ').filter(|(ty, n)| !ty.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_')).map_or(p, |(ty, _)| ty);
                self.written(bare).unwrap_or_default()
            }).collect();
            return Some(Written { name: TUPLE.to_owned(), args: parts, optional: false });
        }
        if t.contains("Function") || t.starts_with('(') || matches!(t, "dynamic" | "void" | "var") {
            return None;
        }
        if let Some(inner) = t.strip_suffix('?') {
            return self.written(inner).map(|w| Written { optional: true, ..w });
        }
        generic(t, '<', '>', &|a| self.written(a))
    }

    fn is_library(&self, ty: &str) -> bool {
        LIBRARY.contains(&ty) || ty == TUPLE
    }

    fn element(&self, ty: &str) -> Option<usize> {
        (LIBRARY.contains(&ty) && !ty.starts_with("Future") && ty != "Map").then_some(0)
    }

    fn indexed(&self, ty: &str) -> Option<LibraryResult> {
        match ty {
            "Map" => Some(LibraryResult::Arg(1, true)),
            "List" => Some(LibraryResult::Arg(0, false)),
            _ => None,
        }
    }

    fn item_closure(&self, _ty: &str, member: &str) -> bool {
        CLOSURES.contains(&member)
    }

    fn call_operator(&self, index: bool) -> Option<&'static str> {
        Some(if index { "[]" } else { "call" })
    }

    fn visible_files(&self, ws: &Workspace, name: &str, at: &At) -> Vec<String> {
        let units = library(ws, &at.unit);
        let mut out: Vec<String> = units.iter().map(|u| u.path.clone()).filter(|p| *p != at.unit.path).collect();
        for i in units[0].imports.iter().filter(|i| !i.export && !i.part && i.alias.is_none() && visible(i, name)) {
            if let Some(t) = target(ws, &units[0].path, &i.path) {
                exporting(ws, &t, name, &mut out);
            }
        }
        out
    }

    fn library(&self, ty: &str, member: &str) -> Option<LibraryResult> {
        if ty == TUPLE || ty == ENTRY {
            return member.strip_prefix('$').and_then(|n| n.parse::<usize>().ok()).filter(|n| *n > 0).map(|n| LibraryResult::Arg(n - 1, false));
        }
        if !matches!(ty, "List" | "Iterable" | "Set" | "Queue") {
            return None;
        }
        match member {
            "first" | "last" | "single" | "elementAt" | "removeLast" | "removeFirst" | "firstWhere" | "lastWhere" => Some(LibraryResult::Arg(0, false)),
            "where" | "toList" | "toSet" | "reversed" | "skip" | "take" => Some(LibraryResult::Same),
            _ => None,
        }
    }

    fn static_context<'t>(&self, node: Node<'t>, src: &Source<'t>) -> bool {
        let mut n = Some(node);
        while let Some(x) = n {
            if x.kind() == "class_member" {
                return named_children(x).into_iter().any(|d| has_token(d, "static") || child_of_kind(d, &["method_signature"]).is_some_and(|m| has_token(m, "static")));
            }
            n = src.parent(x);
        }
        false
    }

    fn lookup(&self, ws: &Workspace, name: &str, at: &At, _object: bool) -> Option<Rc<TypeInfo>> {
        let (unit, i) = declaration_of(ws, name, &at.unit)?;
        let d = &unit.types[i];
        ws.intern(format!("{}#{}", unit.path, d.fqn), || {
            let extensions = ws.declared(&d.name).into_iter().filter(|(u, j)| {
                let e = &u.types[*j];
                e.kind == Kind::Extension && declaration_of(ws, &e.fqn, u).is_some_and(|(v, k)| Rc::ptr_eq(&v, &unit) && k == i)
            }).collect();
            Some(TypeInfo { key: format!("{}#{}", unit.path, d.fqn), name: d.name.clone(), kind: d.kind, parts: vec![(unit.clone(), i)], extensions })
        })
    }
}

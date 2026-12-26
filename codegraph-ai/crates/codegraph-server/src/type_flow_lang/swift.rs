// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Swift. A type name is looked up in the types around it, then in the module of the file (the
//! directory below `Sources`, `Tests` or `Plugins`), then in the repository modules the file imports; extensions add
//! members to the type they name. Overloads are told apart by argument labels, defaults and trailing closures.
use crate::outside_names;
use crate::watcher::swift_bindings::STANDARD;
use super::*;

pub(super) struct Swift;

const TYPES: &[&str] = &["class_declaration", "protocol_declaration"];
const LIBRARY: &[&str] = &["[]", "[:]", "Set", "ArraySlice", "ContiguousArray"];
const CLOSURES: &[&str] = &["map", "forEach", "filter", "compactMap", "flatMap", "contains", "allSatisfy", "first", "last", "firstIndex", "drop", "prefix", "min", "max",
    "partition", "removeAll", "sorted", "reduce"];

fn is_type(node: &Node) -> bool {
    node.kind().ends_with("_type") && node.kind() != "lambda_function_type"
}

/// The members the protocol gives: those of `OptionSet` are not in a type that is only `Sendable`.
fn standard_members(protocol: &str) -> &'static [&'static str] {
    match protocol {
        "Codable" | "Encodable" | "Decodable" => &["encode"],
        "Hashable" => &["hash", "hashValue"],
        "CaseIterable" => &["allCases"],
        "Identifiable" => &["id"],
        "RawRepresentable" => &["rawValue", "hash", "hashValue", "encode"],
        "CustomStringConvertible" => &["description"],
        "CustomDebugStringConvertible" => &["debugDescription"],
        "Error" => &["localizedDescription"],
        "CodingKey" => &["stringValue", "intValue", "description", "debugDescription"],
        "OptionSet" => &["rawValue", "contains", "insert", "remove", "update", "union", "intersection", "subtracting", "symmetricDifference", "isEmpty", "formUnion", "formIntersection",
            "formSymmetricDifference", "subtract", "isSubset", "isSuperset", "isStrictSubset", "isStrictSuperset", "isDisjoint", "encode", "hash", "hashValue"],
        "Equatable" | "Comparable" | "Sendable" | "@unchecked Sendable" | "AnyObject" | "Any" => &[],
        p if p.starts_with("ExpressibleBy") => &[],
        // an enumeration with raw values: `enum E: String`
        _ => &["rawValue", "hash", "hashValue", "encode"],
    }
}

fn has_modifier(node: Node, src: &Source, words: &[&str]) -> bool {
    child_of_kind(node, &["modifiers"]).is_some_and(|m| text(m, src).split_whitespace().any(|w| words.contains(&w)))
}

/// The type written in a node that holds one (`: T`), with the `!` of an implicitly unwrapped optional left out.
fn annotation(node: Node, src: &Source) -> Option<String> {
    named_children(node).into_iter().rfind(is_type).map(|t| text(t, src).to_owned())
}

/// The grammar reads `a + b.c()` and `!b.c()` as a member of the whole operation: a postfix form belongs to the last
/// operand alone.
fn last_operand(node: Node) -> Node {
    let mut n = node;
    while operation(&n) {
        match n.named_child((n.named_child_count() as u32).saturating_sub(1) as _) {
            Some(last) => n = last,
            None => break,
        }
    }
    n
}

fn operation(node: &Node) -> bool {
    matches!(node.kind(), "additive_expression" | "multiplicative_expression" | "comparison_expression" | "equality_expression" | "conjunction_expression"
        | "disjunction_expression" | "nil_coalescing_expression" | "infix_expression" | "bitwise_operation" | "prefix_expression" | "ternary_expression" | "range_expression")
}

fn visibility(node: Node, src: &Source) -> Vis {
    if has_modifier(node, src, &["private"]) { Vis::Private } else if has_modifier(node, src, &["fileprivate"]) { Vis::File } else { Vis::Public }
}

impl Swift {
    fn method(&self, node: Node, src: &Source) -> Option<Method> {
        let ctor = node.kind() == "init_declaration";
        let name = node.child_by_field_name("name")?;
        let mut labels: Vec<(Option<String>, bool, bool)> = Vec::new();
        let mut result = None;
        let mut types = Vec::new();
        let mut cursor = node.walk();
        for (i, c) in node.children(&mut cursor).enumerate() {
            let field = node.field_name_for_child(i as u32);
            if c.kind() == "parameter" {
                let own = named_children(c).into_iter().filter(|x| x.kind() == "simple_identifier").collect::<Vec<_>>();
                let label = own.first().map(|x| text(*x, src)).filter(|l| *l != "_").map(str::to_owned);
                types.push(annotation(c, src));
                labels.push((label, false, text(c, src).trim_end().ends_with("...")));
                result = None;
            } else if c.kind() == "..." {
                if let Some(last) = labels.last_mut() {
                    last.2 = true;
                }
            } else if field == Some("default_value") {
                if let Some(last) = labels.last_mut() {
                    last.1 = true;
                }
            } else if is_type(&c) {
                result = Some(text(c, src).to_owned());
            }
        }
        Some(Method {
            name: text(name, src).to_owned(),
            line: line(node),
            name_line: line(name),
            arity: Some((0, labels.len())),
            labels: Some(labels),
            types,
            result: result.filter(|_| !ctor),
            params: type_parameters(node, src),
            is_static: has_modifier(node, src, &["static", "class"]),
            has_body: node.child_by_field_name("body").is_some(),
            is_ctor: ctor,
            vis: visibility(node, src),
            ..Method::default()
        })
    }

    /// The names and types of a property declaration: `let a: A = x, b = y`.
    fn properties<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        // `let (a, b) = pair`
        if let (Some(p), Some(v)) = (child_of_kind(node, &["pattern"]).filter(|p| p.child_by_field_name("bound_identifier").is_none()), node.child_by_field_name("value")) {
            return self.components(p, v, false, src);
        }
        let mut out: Vec<Bind<'t>> = Vec::new();
        let mut cursor = node.walk();
        for (i, c) in node.children(&mut cursor).enumerate() {
            match (node.field_name_for_child(i as u32), c.kind()) {
                (Some("name"), "pattern") => match c.child_by_field_name("bound_identifier") {
                    Some(n) if names_in(c, src, &["simple_identifier"]).len() == 1 => out.push(Bind { name: text(n, src).to_owned(), how: How::Opaque }),
                    _ => out.extend(names_in(c, src, &["simple_identifier"]).into_iter().map(|name| Bind { name, how: How::Opaque })),
                },
                (_, "type_annotation") => {
                    if let (Some(last), Some(ty)) = (out.last_mut(), annotation(c, src)) {
                        last.how = How::Typed(ty, c);
                    }
                }
                (Some("value"), _) => {
                    if let Some(last) = out.last_mut().filter(|l| matches!(l.how, How::Opaque)) {
                        last.how = How::Init(c);
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The names of a tuple pattern by position, from a value or (`each`) from the elements of a collection.
    fn components<'t>(&self, pattern: Node<'t>, value: Node<'t>, each: bool, src: &Source<'t>) -> Vec<Bind<'t>> {
        let parts: Vec<Node> = named_children(pattern).into_iter().filter(|p| p.kind() != "value_binding_pattern").collect();
        parts.into_iter().enumerate().flat_map(|(i, p)| {
            let names = names_in(p, src, &["simple_identifier"]);
            let plain = names.len() == 1 && text(p, src).trim() == names[0];
            names.into_iter().map(move |name| Bind { name, how: if plain { How::Component(value, i, each) } else { How::Opaque } }).collect::<Vec<_>>()
        }).collect()
    }

    /// The names bound by the conditions of `if`, `guard` and `while` that end before `limit`.
    fn conditions<'t>(&self, node: Node<'t>, limit: usize, src: &Source<'t>) -> Vec<Bind<'t>> {
        let mut out: Vec<Bind<'t>> = Vec::new();
        let mut binding = false;
        let mut pending: Option<Node<'t>> = None;
        let mut cursor = node.walk();
        let children: Vec<(Option<&str>, Node<'t>)> = node.children(&mut cursor).enumerate()
            .map(|(i, c)| (node.field_name_for_child(i as u32), c)).collect();
        for (field, c) in children {
            if c.start_byte() >= limit || matches!(c.kind(), "statements" | "else" | "{") {
                break;
            }
            match (field, c.kind()) {
                // `case .a(let x)`, `case let .a(x)`: before the values, that have the same field
                (_, "pattern" | "switch_pattern") => {
                    pending = None;
                    out.extend(names_in(c, src, &["simple_identifier"]).into_iter().map(|name| Bind { name, how: How::Opaque }));
                }
                (_, "value_binding_pattern") => binding = true,
                (Some("bound_identifier"), _) if binding => {
                    // `let x` alone unwraps the outer `x`
                    out.push(Bind { name: text(c, src).to_owned(), how: How::Unwrapped(c) });
                    pending = Some(c);
                    binding = false;
                }
                (Some("condition"), kind) if c.is_named() && kind != "value_binding_pattern" => {
                    if let (Some(_), Some(last)) = (pending.take(), out.last_mut()) {
                        last.how = if c.end_byte() <= limit { How::Unwrapped(c) } else { How::Opaque };
                    }
                }
                (_, ",") => {
                    pending = None;
                    binding = false;
                }
                _ => {}
            }
        }
        out
    }

    fn declaration(&self, node: Node, src: &Source, outers: &[String], unit: &mut Unit) -> Option<()> {
        let name = node.child_by_field_name("name")?;
        let extension = node.child_by_field_name("declaration_kind").is_some_and(|k| k.kind() == "extension");
        let written = text(name, src).split('<').next()?.trim().to_owned();
        let fqn = match outers.first() {
            Some(outer) if !extension => format!("{outer}.{written}"),
            _ => written.clone(),
        };
        let mut d = TypeDecl {
            name: written.rsplit('.').next()?.to_owned(),
            fqn: fqn.clone(),
            kind: if extension { Kind::Extension } else if node.kind() == "protocol_declaration" { Kind::Interface } else { Kind::Class },
            start: node.start_byte(),
            line: line(node),
            name_line: line(name),
            params: type_parameters(node, src),
            private: has_modifier(node, src, &["private", "fileprivate"]),
            // members of a constrained extension exist only for some arguments of the type
            constrained: extension && child_of_kind(node, &["type_constraints"]).is_some(),
            superclasses: usize::from(node.child_by_field_name("declaration_kind").is_some_and(|k| k.kind() == "class")),
            outers: outers.to_vec(),
            ..TypeDecl::default()
        };
        d.supers = named_children(node).into_iter().filter(|c| c.kind() == "inheritance_specifier")
            .filter_map(|c| c.child_by_field_name("inherits_from")).map(|t| text(t, src).to_owned()).collect();
        let inner: Vec<String> = std::iter::once(fqn).chain(outers.iter().cloned()).collect();
        for m in node.child_by_field_name("body").map(named_children).unwrap_or_default() {
            match m.kind() {
                "function_declaration" | "protocol_function_declaration" | "init_declaration" => d.methods.extend(self.method(m, src)),
                "property_declaration" | "protocol_property_declaration" => {
                    let computed = m.child_by_field_name("computed_value").is_some();
                    for b in self.properties(m, src) {
                        let (ty, init) = match b.how {
                            How::Typed(ty, _) => (Some(ty), None),
                            How::Init(v) if !computed => (None, Some(init_of(self, v, src))),
                            _ => (None, None),
                        };
                        d.fields.push(Field { name: b.name, ty, init, vis: visibility(m, src), is_static: Some(has_modifier(m, src, &["static", "class"])) });
                    }
                }
                "enum_entry" => {
                    let mut cursor = m.walk();
                    d.fields.extend(m.children_by_field_name("name", &mut cursor).map(|n| Field {
                        name: text(n, src).to_owned(),
                        ty: Some(d.name.clone()).filter(|_| m.child_by_field_name("data_contents").is_none()),
                        is_static: Some(true),
                        ..Field::default()
                    }));
                }
                "typealias_declaration" => unit.types.extend(alias(m, src, &inner)),
                // `a[i]`: read as the method `subscript`
                "subscript_declaration" => {
                    let mut cursor = m.walk();
                    let result = m.child_by_field_name("return_type").or_else(|| m.children(&mut cursor).filter(is_type).last());
                    let count = named_children(m).iter().filter(|p| p.kind() == "parameter").count();
                    d.methods.push(Method { name: "subscript".to_owned(), line: line(m), name_line: line(m), arity: Some((count, count)), result: result.map(|t| text(t, src).to_owned()), has_body: true, ..Method::default() });
                }
                k if TYPES.contains(&k) => {
                    self.declaration(m, src, &inner, unit);
                }
                _ => {}
            }
        }
        unit.types.push(d);
        Some(())
    }

    fn call_args<'t>(&self, suffix: Node<'t>, src: &Source<'t>) -> Args<'t> {
        let mut labels = Vec::new();
        let mut nodes = Vec::new();
        for a in child_of_kind(suffix, &["value_arguments"]).map(named_children).unwrap_or_default().into_iter().filter(|a| a.kind() == "value_argument") {
            nodes.extend(a.child_by_field_name("value"));
            labels.push(a.child_by_field_name("name").map(|l| text(l, src).trim_end_matches(':').trim().to_owned()));
        }
        let trailing = named_children(suffix).iter().filter(|c| c.kind() == "lambda_literal").count();
        Args { count: Some(labels.len() + trailing), any: false, nodes: if trailing == 0 { nodes } else { Vec::new() }, labels: Some(labels), trailing }
    }

    /// The type written where a value without its type stands (`.init(…)`): the result of the function it returns from,
    /// or the annotation of the variable it initializes.
    fn expected(&self, node: Node, src: &Source) -> Option<String> {
        let parent = src.parent(node)?;
        match parent.kind() {
            "property_declaration" => child_of_kind(parent, &["type_annotation"]).and_then(|a| annotation(a, src)),
            "control_transfer_statement" => {
                let mut n = parent;
                while let Some(p) = src.parent(n) {
                    match p.kind() {
                        "function_declaration" => return self.method(p, src)?.result,
                        "lambda_literal" | "computed_property" => return None,
                        _ => n = p,
                    }
                }
                None
            }
            _ => None,
        }
    }
}

/// `typealias A = B`; an alias with parameters stands for nothing.
fn alias(node: Node, src: &Source, outers: &[String]) -> Option<TypeDecl> {
    let name = node.child_by_field_name("name")?;
    let simple = text(name, src).to_owned();
    let target = named_children(node).into_iter().rfind(is_type).filter(|t| t.id() != name.id() && child_of_kind(node, &["type_parameters"]).is_none());
    Some(TypeDecl {
        fqn: outers.first().map_or(simple.clone(), |o| format!("{o}.{simple}")),
        name: simple,
        kind: Kind::Alias,
        start: node.start_byte(),
        line: line(node),
        name_line: line(name),
        supers: vec![target.map(|t| text(t, src).to_owned()).unwrap_or_else(|| "?".to_owned())],
        outers: outers.to_vec(),
        ..TypeDecl::default()
    })
}

/// The module of a file of a SwiftPM package laid out by the conventions; empty elsewhere.
fn module_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    let at = parts.iter().rposition(|p| matches!(*p, "Sources" | "Tests" | "Plugins"));
    at.filter(|i| i + 2 < parts.len()).map(|i| parts[i + 1].to_owned()).unwrap_or_default()
}

impl Swift {
    fn declarations(&self, root: Node, src: &Source, path: &str) -> Unit {
        let mut unit = Unit { packages: vec![module_of(path)], ..Unit::default() };
        for n in named_children(root) {
            match n.kind() {
                "import_declaration" => {
                    if let Some(id) = child_of_kind(n, &["identifier"]) {
                        unit.imports.push(Import { path: text(id, src).split('.').next().unwrap_or("").trim().to_owned(), ..Import::default() });
                    }
                }
                "function_declaration" => unit.functions.extend(self.method(n, src)),
                "typealias_declaration" => unit.types.extend(alias(n, src, &[])),
                "property_declaration" => {
                    for b in self.properties(n, src) {
                        let (ty, init) = match b.how {
                            How::Typed(ty, _) => (Some(ty), None),
                            How::Init(v) => (None, Some(init_of(self, v, src))),
                            _ => (None, None),
                        };
                        unit.globals.push(Field { name: b.name, ty, init, ..Field::default() });
                    }
                }
                k if TYPES.contains(&k) => {
                    self.declaration(n, src, &[], &mut unit);
                }
                _ => {}
            }
        }
        unit
    }

    /// The types a class inherits from its superclasses, one after the other, and the first that is not found.
    fn superclasses(&self, ws: &Workspace, unit: &Rc<Unit>, outer: &str) -> (Vec<String>, Option<String>) {
        let mut out = Vec::new();
        let mut place = (unit.clone(), outer.to_owned());
        for _ in 0..MAX_DEPTH {
            let (unit, fqn) = &place;
            let at = At::new(unit.clone(), Vec::new());
            // a type of a function: what it inherits is written there
            if fqn.starts_with('#') {
                let own = unit.types.iter().find(|d| d.fqn == *fqn);
                return (out, own.and_then(|d| d.supers.iter().take(d.superclasses).find(|s| !STANDARD.contains(&s.as_str())).cloned()));
            }
            // (an extension names the type it extends)
            let Some(t) = self.lookup(ws, fqn, &at, false) else { return (out, Some(fqn.clone())) };
            let Some((u, d)) = t.parts.first().map(|(u, i)| (u.clone(), &u.types[*i])) else { return (out, None) };
            let Some(superclass) = d.supers.iter().take(d.superclasses).next().filter(|s| !STANDARD.contains(&s.as_str())) else { return (out, None) };
            let mut at = At::new(u.clone(), d.outers.clone());
            at.pos = Some(d.start);
            let Some(s) = self.written(superclass).and_then(|w| self.lookup(ws, &w.name, &at, false)) else { return (out, Some(superclass.clone())) };
            let Some((v, e)) = s.parts.first().map(|(v, i)| (v.clone(), &v.types[*i])) else { return (out, None) };
            if e.kind != Kind::Class || out.contains(&e.fqn) {
                return (out, None);
            }
            out.push(e.fqn.clone());
            place = (v, e.fqn.clone());
        }
        (out, None)
    }
}

impl Syntax for Swift {
    fn function_value<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Option<Call<'t>> {
        let parent = src.parent(node)?;
        let stands = matches!(parent.kind(), "value_argument" | "property_declaration" | "assignment" | "array_literal" | "ternary_expression" | "nil_coalescing_expression")
            && !matches!(node.kind(), "pattern" | "value_argument_label" | "type_annotation") && parent.child_by_field_name("name") != Some(node) && parent.child_by_field_name("target") != Some(node);
        match self.expr(node, src) {
            Ex::Name(name) if stands => Some(Call { receiver: None, name, args: Args::default() }),
            Ex::OwnField(name) if stands => Some(Call { receiver: Some(Receiver::This), name, args: Args::default() }),
            Ex::Field(o, name) if stands => Some(Call { receiver: Some(Receiver::Node(o)), name, args: Args::default() }),
            _ => None,
        }
    }

    fn language(&self) -> &'static str {
        "swift"
    }

    fn grammar(&self) -> Language {
        codegraph_swift::tree_sitter_language()
    }

    fn type_kinds(&self) -> &'static [&'static str] {
        TYPES
    }

    fn local_types(&self, node: Node, src: &Source) -> Vec<String> {
        if node.kind() != "statements" {
            return Vec::new();
        }
        named_children(node).into_iter().filter(|c| TYPES.contains(&c.kind()) || c.kind() == "typealias_declaration")
            .filter_map(|c| c.child_by_field_name("name")).map(|n| text(n, src).to_owned()).collect()
    }

    fn may_declare(&self, written: &str, member: &str) -> bool {
        if STANDARD.contains(&written) { standard_members(written).contains(&member) } else { outside_names::declares("swift", written, member) }
    }

    fn universal(&self, written: &str) -> bool {
        STANDARD.contains(&written)
    }

    fn listed(&self, written: &str) -> bool {
        !STANDARD.contains(&written) && outside_names::listed("swift", written)
    }

    /// A literal of a basic type is a value of any type that says so, and of the protocols the basic type conforms to.
    fn converts(&self, ws: &Workspace, from: &str, to: &TypeInfo) -> bool {
        let conforms = |parts: &[(Rc<Unit>, usize)], wanted: &dyn Fn(&str) -> bool| parts.iter().any(|(u, i)| u.types[*i].supers.iter().any(|s| wanted(s)));
        conforms(&to.parts, &|s| s.starts_with("ExpressibleBy")) || conforms(&to.extensions, &|s| s.starts_with("ExpressibleBy"))
            || to.kind == Kind::Interface && conforms(&ws.declared(from), &|s| last_segment(s) == to.name)
    }

    fn closure_arity<'t>(&self, closure: Node<'t>, src: &Source<'t>) -> usize {
        if let Some(list) = closure.child_by_field_name("type").and_then(|t| child_of_kind(t, &["lambda_function_type_parameters"])) {
            return list.named_child_count() as usize;
        }
        // `$0`, `$1` of this closure
        let mut most = 0;
        let mut stack = named_children(closure);
        while let Some(n) = stack.pop() {
            if n.kind() == "simple_identifier" {
                most = text(n, src).strip_prefix('$').and_then(|i| i.parse::<usize>().ok()).map_or(most, |i| most.max(i + 1));
            }
            if n.kind() != "lambda_literal" {
                stack.extend(named_children(n));
            }
        }
        most
    }

    fn strict_optional(&self) -> bool {
        true
    }

    fn static_context<'t>(&self, node: Node<'t>, src: &Source<'t>) -> bool {
        let mut n = node;
        while let Some(p) = src.parent(n) {
            if TYPES.contains(&p.kind()) {
                // the body of the type itself: the initial values of its static properties
                return n.kind() == "property_declaration" && has_modifier(n, src, &["static", "class"]);
            }
            if p.kind() == "class_body" || p.kind() == "enum_class_body" {
                if n.kind() == "function_declaration" {
                    return has_modifier(n, src, &["static", "class"]);
                }
                if n.kind() == "property_declaration" {
                    return has_modifier(n, src, &["static", "class"]);
                }
            }
            n = p;
        }
        false
    }

    fn unit(&self, root: Node, src: &Source, path: &str) -> Unit {
        let mut unit = self.declarations(root, src, path);
        // the types a function body declares: known where they stand
        let mut known: HashSet<usize> = unit.types.iter().map(|d| d.start).collect();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if TYPES.contains(&n.kind()) && !known.contains(&n.start_byte()) {
                let from = unit.types.len();
                self.declaration(n, src, &[format!("#{}", n.start_byte())], &mut unit);
                for d in &mut unit.types[from..] {
                    d.local = true;
                    known.insert(d.start);
                }
            }
            stack.extend(named_children(n));
        }
        unit
    }

    fn expr<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Ex<'t> {
        let field = |name: &str| node.child_by_field_name(name);
        match node.kind() {
            "simple_identifier" => match text(node, src).trim_matches('`') {
                "Self" => Ex::Type("Self".to_owned()),
                name if name.starts_with('$') => {
                    let mut n = node;
                    while let Some(p) = src.parent(n) {
                        if p.kind() == "lambda_literal" {
                            return name[1..].parse().map_or(Ex::Other, |i| Ex::Implicit(p, i));
                        }
                        n = p;
                    }
                    Ex::Other
                }
                name => Ex::Name(name.to_owned()),
            },
            "self_expression" => Ex::This,
            "super_expression" => Ex::Super,
            "tuple_expression" => match named_children(node) {
                one if one.len() == 1 => Ex::Same(one[0]),
                all if !has_token(node, ":") => Ex::Tuple(all),
                _ => Ex::Other,
            },
            "nil_literal" => Ex::Nil,
            "array_literal" => Ex::List("[]", named_children(node)),
            "ternary_expression" => match (field("if_true"), field("if_false")) {
                (Some(a), Some(b)) => Ex::Either(vec![a, b]),
                _ => Ex::Other,
            },
            "nil_coalescing_expression" => match (field("value"), field("if_nil")) {
                (Some(a), Some(b)) => Ex::Either(vec![a, b]),
                _ => Ex::Other,
            },
            "additive_expression" | "multiplicative_expression" => match (field("lhs"), field("op"), field("rhs")) {
                // the operator is a static member of its operands' type
                (Some(l), Some(op), Some(rhs)) => Ex::Operator(l, text(op, src).to_owned(), Args::of(vec![l, rhs])),
                _ => Ex::Other,
            },
            "as_expression" => annotation(node, src).map_or(Ex::Other, Ex::Cast),
            "postfix_expression" if field("operation").is_some_and(|o| o.kind() == "bang") => field("target").map_or(Ex::Other, Ex::Unwrap),
            "try_expression" => field("expr").map_or(Ex::Other, Ex::Same),
            "await_expression" => field("expr").map_or(Ex::Other, Ex::Await),
            "navigation_expression" => {
                let name = field("suffix").and_then(|s| s.child_by_field_name("suffix")).filter(|n| n.kind() == "simple_identifier");
                match (field("target"), name) {
                    (Some(target), Some(name)) => Ex::Field(last_operand(target), text(name, src).trim_matches('`').to_owned()),
                    _ => Ex::Other,
                }
            }
            "constructor_expression" => match (field("constructed_type"), child_of_kind(node, &["constructor_suffix"])) {
                (Some(ty), Some(suffix)) => Ex::New(text(ty, src).to_owned(), self.call_args(suffix, src)),
                _ => Ex::Other,
            },
            "call_expression" => {
                let children = named_children(node);
                let (Some(callee), Some(suffix)) = (children.first().copied(), child_of_kind(node, &["call_suffix"])) else { return Ex::Other };
                if text(suffix, src).starts_with('[') {
                    return Ex::Index(last_operand(callee));
                }
                let args = self.call_args(suffix, src);
                // `.init(…)`: the type is the one expected there
                if callee.kind() == "prefix_expression" && text(callee, src) == ".init" {
                    return self.expected(node, src).map_or(Ex::Other, |ty| Ex::New(ty, args));
                }
                let callee = last_operand(callee);
                match self.expr(callee, src) {
                    Ex::Name(name) => Ex::Call(Call { receiver: None, name, args }),
                    Ex::Type(name) => Ex::New(name, args),
                    Ex::Field(target, name) if name == "init" && matches!(target.kind(), "super_expression" | "self_expression") => {
                        Ex::Delegate(target.kind() == "super_expression", None, args)
                    }
                    Ex::Field(target, name) => {
                        let receiver = if target.kind() == "super_expression" { Receiver::Super } else { Receiver::Node(target) };
                        Ex::Call(Call { receiver: Some(receiver), name, args })
                    }
                    _ => Ex::Other,
                }
            }
            _ => Ex::Other,
        }
    }

    fn literal(&self, node: Node, _src: &Source) -> Option<&'static str> {
        Some(match node.kind() {
            "integer_literal" | "hex_literal" | "bin_literal" => "Int",
            "real_literal" => "Double",
            "line_string_literal" | "multi_line_string_literal" => "String",
            "boolean_literal" => "Bool",
            _ => return None,
        })
    }

    fn widens(&self, from: &str, to: &str) -> bool {
        // a literal takes the numeric type written
        matches!((from, to), ("Int", "Double" | "Float" | "UInt" | "Int64" | "Int32" | "CGFloat") | ("Double", "Float" | "CGFloat") | ("String", "Character" | "Substring"))
    }

    fn item_closure(&self, _ty: &str, member: &str) -> bool {
        CLOSURES.contains(&member) && !matches!(member, "min" | "max" | "sorted" | "reduce")
    }

    fn call_operator(&self, index: bool) -> Option<&'static str> {
        index.then_some("subscript")
    }

    fn visible_files(&self, ws: &Workspace, name: &str, at: &At) -> Vec<String> {
        let own = at.unit.packages.first().cloned().unwrap_or_default();
        ws.top_level(name, &["let", "var", "func"]).into_iter().filter(|p| {
            let module = module_of(p);
            **p != at.unit.path && (module == own || !module.is_empty() && at.unit.imports.iter().any(|i| i.path == module))
        }).collect()
    }

    fn module_files(&self, ws: &Workspace, module: &str, name: &str, at: &At) -> Vec<String> {
        let visible = at.unit.packages.first().is_some_and(|m| m == module) || at.unit.imports.iter().any(|i| i.path == module);
        if !visible || module.is_empty() {
            return Vec::new();
        }
        ws.top_level(name, &["let", "var", "func"]).into_iter().filter(|p| module_of(p) == module).collect()
    }

    fn call_at<'t>(&self, name: Node<'t>, src: &Source<'t>) -> Option<Node<'t>> {
        let mut n = name;
        while let Some(p) = src.parent(n) {
            match p.kind() {
                "navigation_suffix" | "navigation_expression" => n = p,
                "user_type" => n = p,
                _ if operation(&p) && p.named_child((p.named_child_count() as u32).saturating_sub(1) as _).is_some_and(|c| c.id() == n.id()) => n = p,
                "constructor_expression" => return Some(p),
                "call_expression" if p.named_child(0).is_some_and(|c| c.id() == n.id()) => return Some(p),
                _ => return None,
            }
        }
        None
    }

    fn eligible(&self, site: &Value) -> bool {
        site["form"].as_str() != Some("reference")
            && !matches!(site["reason"].as_str(), Some("function_reference" | "no_matching_overload" | "not_a_function"))
    }

    fn binds<'t>(&self, parent: Node<'t>, child: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        let mut out = Vec::new();
        let opaque = |node: Node, out: &mut Vec<Bind<'t>>| {
            out.extend(names_in(node, src, &["simple_identifier"]).into_iter().map(|name| Bind { name, how: How::Opaque }));
        };
        match parent.kind() {
            "statements" | "source_file" => {
                let global = parent.kind() == "source_file";
                for s in named_children(parent) {
                    let before = s.end_byte() <= child.start_byte();
                    match s.kind() {
                        "property_declaration" if before || global && s.id() != child.id() => out.extend(self.properties(s, src)),
                        "guard_statement" if before => out.extend(self.conditions(s, s.end_byte(), src)),
                        "function_declaration" if !global => {
                            out.extend(s.child_by_field_name("name").map(|n| Bind { name: text(n, src).to_owned(), how: How::Function(line(s), true) }));
                        }
                        _ => {}
                    }
                }
            }
            "if_statement" | "while_statement" | "guard_statement" => {
                // the names hold in the conditions that follow and in the first branch
                let mut cursor = parent.walk();
                let otherwise = parent.children(&mut cursor).find(|c| c.kind() == "else").map_or(usize::MAX, |e| e.start_byte());
                if child.start_byte() < otherwise {
                    out.extend(self.conditions(parent, child.start_byte(), src));
                }
            }
            "for_statement" => {
                if let (Some(item), Some(collection)) = (parent.child_by_field_name("item"), parent.child_by_field_name("collection")) {
                    if child.id() != collection.id() && child.id() != item.id() {
                        match item.child_by_field_name("bound_identifier") {
                            Some(n) if !has_token(parent, "case") && names_in(item, src, &["simple_identifier"]).len() == 1 => {
                                out.push(Bind { name: text(n, src).to_owned(), how: How::Element(collection) });
                            }
                            None if !has_token(parent, "case") => out.extend(self.components(item, collection, true, src)),
                            _ => opaque(item, &mut out),
                        }
                    }
                }
            }
            "switch_entry" => {
                for p in named_children(parent).into_iter().filter(|p| p.kind() == "switch_pattern" && p.id() != child.id()) {
                    // `case let n as T`
                    let names = names_in(p, src, &["simple_identifier"]);
                    let typed = p.named_child(0).and_then(|q| annotation(q, src).map(|ty| (ty, q))).filter(|_| names.len() == 1 && text(p, src).contains(" as "));
                    match typed {
                        Some((ty, q)) => out.push(Bind { name: names[0].clone(), how: How::Typed(ty, q) }),
                        None => opaque(p, &mut out),
                    }
                }
            }
            "catch_block" => {
                out.push(Bind { name: "error".to_owned(), how: How::Opaque });
                if let Some(p) = parent.child_by_field_name("error") {
                    opaque(p, &mut out);
                }
            }
            "function_declaration" | "init_declaration" | "subscript_declaration" => {
                for p in named_children(parent).into_iter().filter(|p| p.kind() == "parameter") {
                    let Some(n) = named_children(p).into_iter().filter(|x| x.kind() == "simple_identifier").last() else { continue };
                    let variadic = text(p, src).trim_end().ends_with("...") || p.next_sibling().is_some_and(|s| s.kind() == "...");
                    let how = match annotation(p, src) {
                        Some(ty) if variadic => How::Typed(format!("[{ty}]"), p),
                        Some(ty) => How::Typed(ty, p),
                        None => How::Opaque,
                    };
                    out.push(Bind { name: text(n, src).to_owned(), how });
                }
            }
            "computed_setter" | "willset_clause" | "didset_clause" | "willset_didset_block" => opaque(parent.named_child(0).unwrap_or(parent), &mut out),
            "lambda_literal" => {
                for c in parent.child_by_field_name("captures").map(named_children).unwrap_or_default() {
                    if let (Some(n), Some(_)) = (c.child_by_field_name("name"), c.child_by_field_name("value")) {
                        opaque(n, &mut out);
                    }
                }
                let list = parent.child_by_field_name("type").and_then(|t| child_of_kind(t, &["lambda_function_type_parameters"]));
                for (i, p) in list.map(named_children).unwrap_or_default().into_iter().enumerate() {
                    let Some(n) = named_children(p).into_iter().filter(|x| x.kind() == "simple_identifier").last() else { continue };
                    let how = annotation(p, src).map_or(How::Parameter(parent, i), |ty| How::Typed(ty, p));
                    out.push(Bind { name: text(n, src).to_owned(), how });
                }
            }
            _ => {}
        }
        out
    }

    fn written(&self, written: &str) -> Option<Written> {
        let mut t = written.trim();
        loop {
            let Some(rest) = ["inout ", "@escaping ", "@autoclosure ", "@Sendable ", "borrowing ", "consuming ", "__owned ", "__shared ", "any ", "some ", "isolated "]
                .iter().find_map(|p| t.strip_prefix(p)) else { break };
            t = rest.trim_start();
        }
        if t.contains("->") || t.contains('&') {
            return None;
        }
        if let Some(inner) = t.strip_suffix('?') {
            return self.written(inner).map(|w| Written { optional: true, ..w });
        }
        if let Some(inner) = t.strip_suffix('!') {
            return self.written(inner);
        }
        if let Some(inner) = t.strip_prefix('[').and_then(|i| i.strip_suffix(']')) {
            let parts = split_top(inner, ':');
            let name = if parts.len() == 2 { "[:]" } else { "[]" };
            return Some(Written { name: name.to_owned(), args: parts.into_iter().map(|p| self.written(p).unwrap_or_default()).collect(), optional: false });
        }
        if let Some(inner) = t.strip_prefix('(').and_then(|i| i.strip_suffix(')')) {
            let parts = split_top(inner, ',');
            return match parts.len() {
                1 if inner.is_empty() => None,
                1 => self.written(inner),
                // `(a: A, B)`: a label is no part of the type
                _ => Some(Written { name: TUPLE.to_owned(), args: parts.into_iter().map(|p| self.written(split_top(p, ':').last().copied().unwrap_or(p)).unwrap_or_default()).collect(), optional: false }),
            };
        }
        let mut w = generic(t, '<', '>', &|a| self.written(a))?;
        match w.name.as_str() {
            "Optional" if w.args.len() == 1 => return w.args.pop().map(|w| Written { optional: true, ..w }),
            "Array" if w.args.len() == 1 => w.name = "[]".to_owned(),
            "Dictionary" if w.args.len() == 2 => w.name = "[:]".to_owned(),
            _ => {}
        }
        Some(w)
    }

    fn is_library(&self, ty: &str) -> bool {
        LIBRARY.contains(&ty) || ty == TUPLE
    }

    fn element(&self, ty: &str) -> Option<usize> {
        (LIBRARY.contains(&ty) && ty != "[:]").then_some(0)
    }

    fn indexed(&self, ty: &str) -> Option<LibraryResult> {
        // `m[k]` is optional
        match ty {
            "[:]" => Some(LibraryResult::Arg(1, true)),
            "[]" | "ArraySlice" | "ContiguousArray" => Some(LibraryResult::Arg(0, false)),
            _ => None,
        }
    }

    fn library(&self, ty: &str, member: &str) -> Option<LibraryResult> {
        if ty == ENTRY {
            return match member {
                "key" | "0" => Some(LibraryResult::Arg(0, false)),
                "value" | "1" => Some(LibraryResult::Arg(1, false)),
                _ => None,
            };
        }
        if ty == TUPLE {
            return member.parse().ok().map(|i| LibraryResult::Arg(i, false));
        }
        if ty == "[:]" {
            return None;
        }
        match member {
            "first" | "last" | "randomElement" | "min" | "max" | "popLast" => Some(LibraryResult::Arg(0, true)),
            "removeFirst" | "removeLast" => Some(LibraryResult::Arg(0, false)),
            "filter" | "sorted" | "reversed" | "shuffled" | "prefix" | "suffix" | "dropFirst" | "dropLast" => Some(LibraryResult::Same),
            _ => None,
        }
    }

    fn lookup(&self, ws: &Workspace, name: &str, at: &At, _object: bool) -> Option<Rc<TypeInfo>> {
        let name = name.trim_matches('`');
        let first = name.split('.').next()?;
        if at.unit.opaque_types.contains(first) {
            return None;
        }
        let own = at.unit.packages.first().cloned().unwrap_or_default();
        let imported = |m: &str| !m.is_empty() && at.unit.imports.iter().any(|i| i.path == m);
        let find = |fqn: &str, only: Option<&str>| -> Vec<(Rc<Unit>, usize)> {
            ws.declared(last_segment(fqn)).into_iter().filter(|(u, i)| {
                let d = &u.types[*i];
                let module = u.packages.first().map_or("", String::as_str);
                d.kind != Kind::Extension && !d.local && d.fqn == fqn && (!d.private || u.path == at.unit.path)
                    && match only { Some(m) => module == m, None => module == own || imported(module) }
            }).collect()
        };
        let build = |all: Vec<(Rc<Unit>, usize)>| -> Option<Rc<TypeInfo>> {
            let (unit, i) = &all[..] .iter().find(|(u, _)| u.path == at.unit.path).filter(|_| all.iter().filter(|(u, _)| u.path == at.unit.path).count() == 1)
                .or_else(|| all.iter().find(|(u, _)| u.packages.first() == Some(&own)).filter(|_| all.iter().filter(|(u, _)| u.packages.first() == Some(&own)).count() == 1))
                .or_else(|| if all.len() == 1 { all.first() } else { None })?;
            let d = &unit.types[*i];
            let module = unit.packages.first().cloned().unwrap_or_default();
            ws.intern(format!("{module}|{}|{}", d.fqn, if d.private { unit.path.as_str() } else { "" }), || {
                let extensions = ws.declared(&d.name).into_iter().filter(|(u, j)| {
                    let e = &u.types[*j];
                    let m = u.packages.first().map_or("", String::as_str);
                    e.kind == Kind::Extension && (e.fqn == d.fqn || e.fqn == format!("{module}.{}", d.fqn))
                        && (m == module || u.imports.iter().any(|x| x.path == module))
                }).collect();
                Some(TypeInfo { key: format!("{module}|{}|{}", d.fqn, if d.private { unit.path.as_str() } else { "" }), name: d.name.clone(), kind: d.kind, parts: vec![(unit.clone(), *i)], extensions })
            })
        };
        // the types around, each nested scope outwards
        for outer in &at.outers {
            let all = find(&format!("{outer}.{name}"), None);
            if !all.is_empty() {
                return build(all);
            }
            // a type inherited from a superclass, in this class or in one around it
            if name == outer || at.unit.types.iter().any(|d| d.fqn == *outer && d.kind == Kind::Alias) {
                continue;
            }
            let (superclasses, outside) = self.superclasses(ws, &at.unit, outer);
            for superclass in superclasses {
                let all = find(&format!("{superclass}.{name}"), None);
                if !all.is_empty() {
                    return build(all);
                }
            }
            if outside.is_some_and(|w| self.may_declare(&w, first) || ws.one_declares(&w, first, |_| false)) {
                return None;
            }
        }
        let all = find(name, None);
        if !all.is_empty() {
            return build(all);
        }
        // `Module.Type`
        let (module, rest) = name.split_once('.')?;
        if module == own || imported(module) { build(find(rest, Some(module))) } else { None }
    }
}

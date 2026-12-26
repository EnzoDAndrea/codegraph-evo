// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Scala. A type name is looked up as the compiler does: the types around it, the file, the
//! explicit imports, the wildcard imports, the packages of the file; an explicit import of a name the repository does
//! not declare hides every homonym.
use crate::outside_names;
use super::*;

pub(super) struct Scala;

const TYPES: &[&str] = &["class_definition", "object_definition", "trait_definition", "enum_definition", "package_object"];
const LIBRARY: &[&str] = &["Option", "Some", "List", "Seq", "Vector", "Set", "IndexedSeq", "Array", "Iterable", "Iterator", "Try", "Map"];
const CLOSURES: &[&str] = &["map", "foreach", "filter", "filterNot", "exists", "forall", "find", "flatMap", "count", "partition", "takeWhile", "dropWhile", "sortBy", "groupBy",
    "maxBy", "minBy", "collect", "span", "fold", "tapEach", "withFilter"];

/// What every class has; the supertypes that give nothing else.
const UNIVERSAL: &[&str] = &["AnyRef", "Any", "AnyVal", "Object", "Serializable", "java.io.Serializable", "scala.Serializable", "Product", "Equals"];
const UNIVERSAL_MEMBERS: &[&str] = &["toString", "equals", "hashCode", "getClass", "clone", "finalize", "notify", "notifyAll", "wait", "eq", "ne", "synchronized", "isInstanceOf",
    "asInstanceOf", "productArity", "productElement", "productPrefix", "productIterator", "canEqual", "productElementName", "productElementNames"];

/// The body of `new T { … }`.
fn anonymous<'t>(node: Node<'t>, src: &Source<'t>) -> bool {
    node.kind() == "template_body" && src.parent(node).is_some_and(|p| p.kind() == "instance_expression")
}

/// The type `new T(…) { … }` names.
fn instance_type(node: Node) -> Option<Node> {
    child_of_kind(node, &["type_identifier", "generic_type", "stable_type_identifier"])
}

/// `private` and `private[this]`; `private[p]` is visible in the package.
fn visibility(node: Node, src: &Source) -> Vis {
    let modifiers = child_of_kind(node, &["modifiers"]).map(|m| text(m, src).split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let private = modifiers.split_whitespace().any(|w| matches!(w, "private" | "private[this]"));
    if private { Vis::Private } else { Vis::Public }
}

/// A `def` that takes arguments: without them its name evaluates it.
fn takes_arguments(node: Node) -> bool {
    let mut cursor = node.walk();
    let some = node.children_by_field_name("parameters", &mut cursor).any(|l| l.kind() == "parameters" && l.named_child_count() > 0);
    some
}

fn written_type(node: Node, src: &Source) -> String {
    text(node, src).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parameters of one list: accepted argument counts.
fn arity(list: Node) -> (usize, usize) {
    let params: Vec<Node> = named_children(list).into_iter().filter(|p| matches!(p.kind(), "parameter" | "class_parameter")).collect();
    let optional = params.iter().filter(|p| p.child_by_field_name("default_value").is_some()).count();
    let repeated = params.iter().any(|p| p.child_by_field_name("type").is_some_and(|t| t.kind() == "repeated_parameter_type"));
    (params.len() - optional - usize::from(repeated), if repeated { usize::MAX } else { params.len() })
}

/// The arguments of a call; a named one leaves only their number.
fn arguments<'t>(list: Node<'t>) -> Args<'t> {
    let nodes: Vec<Node> = named_children(list).into_iter().filter(|c| !c.is_extra()).collect();
    if nodes.iter().any(|n| n.kind() == "assignment_expression") { Args::count(nodes.len()) } else { Args::of(nodes) }
}

/// The written parameter types of a list.
fn types(list: Node, src: &Source) -> Vec<Option<String>> {
    named_children(list).into_iter().filter(|p| matches!(p.kind(), "parameter" | "class_parameter"))
        .map(|p| p.child_by_field_name("type").map(|t| if t.kind() == "repeated_parameter_type" { t.child_by_field_name("type").unwrap_or(t) } else { t }).map(|t| written_type(t, src))).collect()
}

/// The names a pattern binds by position (`(a, b)`), the others without a type.
fn components<'t>(pattern: Node<'t>, value: Node<'t>, each: bool, src: &Source<'t>) -> Vec<Bind<'t>> {
    if pattern.kind() != "tuple_pattern" {
        return patterns(pattern, src).into_iter().map(|name| Bind { name, how: How::Opaque }).collect();
    }
    named_children(pattern).into_iter().enumerate().flat_map(|(i, p)| match p.kind() {
        "identifier" => vec![Bind { name: text(p, src).to_owned(), how: How::Component(value, i, each) }],
        _ => patterns(p, src).into_iter().map(|name| Bind { name, how: How::Opaque }).collect(),
    }).collect()
}

fn patterns(node: Node, src: &Source) -> Vec<String> {
    names_in(node, src, &["identifier"])
}

/// `type A = B`, `type A[T] = B[T]`; an alias with other parameters, or without a type, keeps its name and stands for nothing.
fn alias(node: Node, src: &Source, prefix: &str, outers: &[String]) -> Option<TypeDecl> {
    let name = node.child_by_field_name("name")?;
    let simple = text(name, src).to_owned();
    let target = node.child_by_field_name("type").and_then(|t| match node.child_by_field_name("type_parameters") {
        None => Some(t),
        Some(p) => {
            let given = t.child_by_field_name("type_arguments").filter(|_| t.kind() == "generic_type")?;
            let words = |n: Node| named_children(n).into_iter().map(|c| text(c, src).to_owned()).collect::<Vec<_>>();
            (words(p) == words(given)).then(|| t.child_by_field_name("type")).flatten()
        }
    });
    Some(TypeDecl {
        fqn: if prefix.is_empty() { simple.clone() } else { format!("{prefix}.{simple}") },
        name: simple,
        kind: Kind::Alias,
        start: node.start_byte(),
        line: line(node),
        name_line: line(name),
        supers: vec![target.map(|t| written_type(t, src)).unwrap_or_else(|| "?".to_owned())],
        outers: outers.to_vec(),
        ..TypeDecl::default()
    })
}

fn is_super(node: Node, src: &Source) -> bool {
    node.kind() == "identifier" && text(node, src) == "super"
}

impl Scala {
    fn method(&self, node: Node, src: &Source) -> Option<Method> {
        let name = node.child_by_field_name("name")?;
        let mut cursor = node.walk();
        let lists: Vec<Node> = node.children_by_field_name("parameters", &mut cursor).filter(|p| p.kind() == "parameters").collect();
        let list = lists.first().copied();
        // a second explicit list: a call with one gives a function, not the written result
        let curried = lists.iter().skip(1).any(|l| !has_token(*l, "implicit") && !has_token(*l, "using"));
        let body = node.child_by_field_name("body");
        Some(Method {
            name: text(name, src).to_owned(),
            is_ctor: text(name, src) == "this",
            line: line(node),
            name_line: line(name),
            arity: list.map(arity),
            result: node.child_by_field_name("return_type").filter(|_| !curried).map(|t| written_type(t, src)),
            value: body.filter(|_| !curried).map(|b| init_of(self, b, src)),
            types: list.map(|l| types(l, src)).unwrap_or_default(),
            params: type_parameters(node, src),
            has_body: body.is_some(),
            vis: visibility(node, src),
            ..Method::default()
        })
    }

    /// The members of a template body.
    fn members(&self, body: Option<Node>, src: &Source, d: &mut TypeDecl) {
        for m in body.map(named_children).unwrap_or_default() {
            match m.kind() {
                "function_definition" | "function_declaration" => d.methods.extend(self.method(m, src)),
                "val_definition" | "var_definition" | "val_declaration" | "var_declaration" => {
                    let ty = m.child_by_field_name("type").map(|t| written_type(t, src));
                    let pattern = m.child_by_field_name("pattern").or_else(|| m.child_by_field_name("name"));
                    let vis = visibility(m, src);
                    match pattern {
                        Some(p) if p.kind() == "identifier" => d.fields.push(Field {
                            name: text(p, src).to_owned(),
                            init: m.child_by_field_name("value").map(|v| init_of(self, v, src)),
                            ty,
                            vis,
                            ..Field::default()
                        }),
                        Some(p) => d.fields.extend(patterns(p, src).into_iter().map(|name| Field { name, vis, ..Field::default() })),
                        None => {}
                    }
                }
                _ => {}
            }
        }
    }

    /// The types a function body or a block declares, and the classes without a name: known where they stand.
    fn local_declarations(&self, root: Node, src: &Source, unit: &mut Unit) {
        let mut known: HashMap<usize, Rc<Vec<String>>> = unit.types.iter().map(|d| (d.start, Rc::new(std::iter::once(d.fqn.clone()).chain(d.outers.iter().cloned()).collect()))).collect();
        let mut stack: Vec<(Node, Rc<Vec<String>>)> = vec![(root, Rc::default())];
        while let Some((n, outers)) = stack.pop() {
            let mut around = outers.clone();
            if let Some(own) = known.get(&n.start_byte()).filter(|_| TYPES.contains(&n.kind())) {
                around = own.clone();
            } else if TYPES.contains(&n.kind()) {
                let place = format!("{}#{}", outers.first().map_or("", String::as_str), n.start_byte());
                let from = unit.types.len();
                self.declaration(n, src, &place, &outers, unit);
                for d in &mut unit.types[from..] {
                    d.local = true;
                    known.insert(d.start, Rc::new(std::iter::once(d.fqn.clone()).chain(d.outers.iter().cloned()).collect()));
                }
                around = known.get(&n.start_byte()).cloned().unwrap_or(outers);
            } else if n.kind() == "instance_expression" {
                if let (Some(body), Some(ty)) = (child_of_kind(n, &["template_body"]), instance_type(n)) {
                    let fqn = format!("{}#{}", outers.first().map_or("", String::as_str), body.start_byte());
                    let mut d = TypeDecl { fqn: fqn.clone(), start: body.start_byte(), line: line(body), name_line: line(body), outers: outers.to_vec(), local: true, superclasses: 1, ..TypeDecl::default() };
                    d.supers.push(written_type(ty, src));
                    let mut cursor = n.walk();
                    // `new A with B { … }`
                    d.mixins = n.named_children(&mut cursor).filter(|c| c.end_byte() <= body.start_byte() && c.id() != ty.id() && matches!(c.kind(), "type_identifier" | "generic_type" | "stable_type_identifier"))
                        .map(|c| written_type(c, src)).collect();
                    d.mixins.reverse();
                    self.members(Some(body), src, &mut d);
                    unit.types.push(d);
                    known.insert(body.start_byte(), Rc::new(std::iter::once(fqn).chain(outers.iter().cloned()).collect()));
                }
            } else if anonymous(n, src) {
                around = known.get(&n.start_byte()).cloned().unwrap_or(outers);
            }
            stack.extend(named_children(n).into_iter().map(|c| (c, around.clone())));
        }
    }

    fn declaration(&self, node: Node, src: &Source, prefix: &str, outers: &[String], unit: &mut Unit) -> Option<()> {
        let name = node.child_by_field_name("name")?;
        let simple = text(name, src).to_owned();
        let fqn = if prefix.is_empty() { simple.clone() } else { format!("{prefix}.{simple}") };
        let kind = match node.kind() {
            "trait_definition" => Kind::Interface,
            "object_definition" | "package_object" => Kind::Object,
            _ => Kind::Class,
        };
        let mut d = TypeDecl {
            name: simple,
            fqn: fqn.clone(),
            kind,
            start: node.start_byte(),
            line: line(node),
            name_line: line(name),
            params: type_parameters(node, src),
            implicit_of: None,
            case_class: has_token(node, "case") || child_of_kind(node, &["modifiers"]).is_some_and(|m| text(m, src).split_whitespace().any(|w| w == "case")),
            outers: outers.to_vec(),
            superclasses: 1,
            ..TypeDecl::default()
        };
        if let Some(extend) = node.child_by_field_name("extend") {
            let mut cursor = extend.walk();
            for (i, t) in extend.children_by_field_name("type", &mut cursor).filter(|t| t.is_named()).enumerate() {
                let written = written_type(t, src);
                // `extends A with B`: read as one compound type by the grammar when `A` takes no arguments
                for (j, part) in written.split(" with ").enumerate() {
                    if i + j == 0 { d.supers.push(part.trim().to_owned()) } else { d.mixins.insert(0, part.trim().to_owned()) }
                }
            }
        }
        let mut cursor = node.walk();
        for (i, list) in node.children_by_field_name("class_parameters", &mut cursor).enumerate() {
            if i == 0 && kind == Kind::Class {
                d.methods.push(Method { name: "this".to_owned(), arity: Some(arity(list)), types: types(list, src), line: 0, is_ctor: true, has_body: true, ..Method::default() });
            }
            for p in named_children(list).into_iter().filter(|p| p.kind() == "class_parameter") {
                if let Some(n) = p.child_by_field_name("name") {
                    // a parameter without `val` belongs to the class only
                    let member = d.case_class || has_token(p, "val") || has_token(p, "var");
                    let vis = if member { visibility(p, src) } else { Vis::Private };
                    d.fields.push(Field { name: text(n, src).to_owned(), ty: p.child_by_field_name("type").map(|t| written_type(t, src)), init: None, vis, ..Field::default() });
                }
            }
        }
        // `implicit class Ops(n: Node)`: its methods are called on a `Node`
        let implicit = has_token(node, "implicit") || child_of_kind(node, &["modifiers"]).is_some_and(|m| text(m, src).split_whitespace().any(|w| w == "implicit"));
        if implicit && kind == Kind::Class {
            d.implicit_of = d.fields.first().and_then(|f| f.ty.clone());
        }
        let inner: Vec<String> = std::iter::once(fqn.clone()).chain(outers.iter().cloned()).collect();
        self.members(node.child_by_field_name("body"), src, &mut d);
        for m in node.child_by_field_name("body").map(named_children).unwrap_or_default() {
            match m.kind() {
                "type_definition" => unit.types.extend(alias(m, src, &fqn, &inner)),
                k if TYPES.contains(&k) => {
                    self.declaration(m, src, &fqn, &inner, unit);
                }
                _ => {}
            }
        }
        unit.types.push(d);
        Some(())
    }

    fn imports(&self, node: Node, src: &Source, unit: &mut Unit) {
        // `import a.b.{C => D, _}, e.F`: each path starts after a comma of the declaration
        let whole = text(node, src).trim_start();
        let Some(rest) = whole.strip_prefix("import") else { return };
        // an import holds from where it stands to the end of its block
        let scope = src.parent(node).filter(|p| !matches!(p.kind(), "compilation_unit" | "package_clause") && src.parent(*p).is_none_or(|g| g.kind() != "package_clause"))
            .map(|p| (node.end_byte(), p.end_byte()));
        for path in split_top(rest, ',') {
            let path = path.split_whitespace().collect::<Vec<_>>().join(" ");
            let (base, selectors) = match path.split_once(".{") {
                Some((b, s)) => (b.to_owned(), s.trim_end_matches('}').split(',').map(|x| x.trim().to_owned()).collect::<Vec<_>>()),
                None => match path.rsplit_once('.') {
                    Some((b, last)) => (b.to_owned(), vec![last.to_owned()]),
                    None => continue,
                },
            };
            // `{a => _, _}`: every name but `a`
            let hide: Vec<String> = selectors.iter().filter_map(|s| s.split_once("=>").or_else(|| s.split_once(" as "))).filter(|(_, a)| a.trim() == "_").map(|(n, _)| n.trim().to_owned()).collect();
            for s in selectors {
                let (name, alias) = match s.split_once("=>").or_else(|| s.split_once(" as ")) {
                    Some((n, a)) => (n.trim().to_owned(), a.trim().to_owned()),
                    None => (s.clone(), s.clone()),
                };
                if matches!(name.as_str(), "_" | "*") {
                    unit.imports.push(Import { path: base.clone(), wildcard: true, hide: hide.clone(), scope, ..Import::default() });
                } else if name != "given" && alias != "_" {
                    unit.imports.push(Import { path: format!("{base}.{name}"), alias: Some(alias), scope, ..Import::default() });
                }
            }
        }
    }
}

impl Syntax for Scala {
    fn function_value<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Option<Call<'t>> {
        // an argument, the operand of an infix call, a value given to a name, `f _`
        let parent = src.parent(node)?;
        let stands = match parent.kind() {
            "arguments" | "method_value" => true,
            "infix_expression" => parent.child_by_field_name("right") == Some(node),
            "val_definition" | "var_definition" => parent.child_by_field_name("value") == Some(node),
            _ => false,
        };
        match self.expr(node, src) {
            Ex::Name(name) if stands => Some(Call { receiver: None, name, args: Args::default() }),
            Ex::Field(o, name) if stands => Some(Call { receiver: Some(Receiver::Node(o)), name, args: Args::default() }),
            _ => None,
        }
    }

    fn naming_calls(&self) -> bool {
        true
    }

    fn language(&self) -> &'static str {
        "scala"
    }

    fn grammar(&self) -> Language {
        codegraph_scala::tree_sitter_language()
    }

    fn type_kinds(&self) -> &'static [&'static str] {
        TYPES
    }

    fn type_node<'t>(&self, node: Node<'t>, src: &Source<'t>) -> bool {
        TYPES.contains(&node.kind()) || anonymous(node, src)
    }

    /// `extends Base(f(1))`: the arguments do not see the members of the class.
    fn inside(&self, child: Node) -> bool {
        child.kind() != "extends_clause"
    }

    fn may_declare(&self, written: &str, member: &str) -> bool {
        if UNIVERSAL.contains(&written) { UNIVERSAL_MEMBERS.contains(&member) } else { outside_names::declares("scala", written, member) }
    }

    fn conversions(&self) -> bool {
        true
    }

    fn universal(&self, written: &str) -> bool {
        UNIVERSAL.contains(&written)
    }

    /// `v.x = e` calls `x_=`.
    fn setter<'t>(&self, member: Node<'t>, name: &str, _raw: &str, src: &Source<'t>) -> Option<String> {
        src.parent(member).filter(|p| p.kind() == "assignment_expression" && p.child_by_field_name("left") == Some(member)).map(|_| format!("{name}_="))
    }

    fn diverges(&self, node: Node, src: &Source) -> bool {
        matches!(node.kind(), "throw_expression" | "return_expression") || matches!(text(node, src), "???" | "null") || text(node, src).starts_with("sys.error(")
    }

    fn closure_arity<'t>(&self, closure: Node<'t>, _src: &Source<'t>) -> usize {
        closure.child_by_field_name("parameters").filter(|p| p.kind() == "bindings").map_or(1, |p| p.named_child_count() as usize)
    }

    fn builds_library(&self, name: &str) -> bool {
        matches!(name, "Option" | "Some" | "List" | "Seq" | "Vector" | "Set" | "IndexedSeq" | "Array" | "Iterable")
    }

    /// An import that names it, or a type of the repository, decides; the names of `scala.collection` keep their shape.
    fn standard(&self, ws: &Workspace, name: &str, at: &At) -> bool {
        name == TUPLE || ws.declared(name).is_empty() && !at.unit.opaque_types.contains(name)
            && at.unit.imports.iter().filter(|i| i.alias.as_deref() == Some(name)).all(|i| i.path.starts_with("scala."))
    }

    /// An `implicit def` or a `given` that writes the type may convert to it.
    fn converts(&self, ws: &Workspace, _from: &str, to: &TypeInfo) -> bool {
        ws.conversions().iter().any(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == to.name))
    }

    fn local_types(&self, node: Node, src: &Source) -> Vec<String> {
        if !matches!(node.kind(), "block" | "indented_block" | "case_clause") {
            return Vec::new();
        }
        named_children(node).into_iter().filter(|c| TYPES.contains(&c.kind()) || c.kind() == "type_definition")
            .filter_map(|c| c.child_by_field_name("name")).map(|n| text(n, src).to_owned()).collect()
    }

    fn nested_sees_outer(&self) -> bool {
        true
    }

    fn unit(&self, root: Node, src: &Source, _path: &str) -> Unit {
        let mut unit = Unit::default();
        let mut package = String::new();
        // (node, package prefix); a `package p { … }` holds its declarations in a body
        let mut stack: Vec<Node> = named_children(root).into_iter().rev().collect();
        while let Some(n) = stack.pop() {
            match n.kind() {
                "package_clause" => {
                    let Some(name) = n.child_by_field_name("name") else { continue };
                    let segment = text(name, src).split_whitespace().collect::<String>();
                    if let Some(body) = n.child_by_field_name("body") {
                        if named_children(root).iter().filter(|c| c.kind() == "package_clause").count() > 1 {
                            // several package blocks in one file: the names of each are not told apart
                            return Unit::default();
                        }
                        stack.extend(named_children(body).into_iter().rev());
                    }
                    package = if package.is_empty() { segment } else { format!("{package}.{segment}") };
                    // `package a.b` opens `a.b` only; `package a` then `package b` open both
                    unit.packages.insert(0, package.clone());
                }
                "import_declaration" => {}
                "type_definition" => unit.types.extend(alias(n, src, &package, &[])),
                k if TYPES.contains(&k) => {
                    self.declaration(n, src, &package, &[], &mut unit);
                }
                "function_definition" => unit.functions.extend(self.method(n, src)),
                _ => {}
            }
        }
        // imports anywhere in the file
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if n.kind() == "import_declaration" {
                self.imports(n, src, &mut unit);
                continue;
            }
            stack.extend(named_children(n));
        }
        self.local_declarations(root, src, &mut unit);
        unit
    }

    fn expr<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Ex<'t> {
        match node.kind() {
            "identifier" => match text(node, src) {
                "this" => Ex::This,
                "super" => Ex::Super,
                name => Ex::Name(name.to_owned()),
            },
            "parenthesized_expression" => named_children(node).into_iter().next().map_or(Ex::Other, Ex::Same),
            "ascription_expression" => node.child_by_field_name("type").map_or(Ex::Other, |t| Ex::Cast(written_type(t, src))),
            "instance_expression" => {
                let Some(ty) = instance_type(node) else { return Ex::Other };
                Ex::New(written_type(ty, src), child_of_kind(node, &["arguments"]).map_or_else(|| Args::count(0), arguments))
            }
            // `extends Base(1)`: the constructor of the superclass
            "extends_clause" => match (node.child_by_field_name("type"), child_of_kind(node, &["arguments"])) {
                (Some(ty), Some(list)) if ty.end_byte() <= list.start_byte() => Ex::New(written_type(ty, src), arguments(list)),
                _ => Ex::Other,
            },
            "if_expression" => match (node.child_by_field_name("consequence"), node.child_by_field_name("alternative")) {
                (Some(a), Some(b)) => Ex::Either(vec![a, b]),
                _ => Ex::Other,
            },
            "tuple_expression" => Ex::Tuple(named_children(node)),
            "null_literal" => Ex::Nil,
            "block" | "indented_block" if node.named_child_count() == 1 => node.named_child(0).map_or(Ex::Other, Ex::Same),
            // `_.m()`: the parameter of the closure the whole argument is
            "wildcard" => {
                let mut n = node;
                while let Some(p) = src.parent(n).filter(|p| p.kind() != "arguments") {
                    n = p;
                }
                // each `_` is a parameter: a function of one has one
                let mut found = 0;
                let mut stack = vec![n];
                while let Some(x) = stack.pop() {
                    found += usize::from(x.kind() == "wildcard");
                    stack.extend(named_children(x).into_iter().filter(|c| c.kind() != "arguments"));
                }
                if src.parent(n).is_some() && found == 1 { Ex::Implicit(n, 0) } else { Ex::Other }
            }
            "field_expression" => match (node.child_by_field_name("value"), node.child_by_field_name("field")) {
                (Some(v), Some(f)) if is_super(v, src) => Ex::Call(Call { receiver: Some(Receiver::Super), name: text(f, src).to_owned(), args: Args::default() }),
                (Some(v), Some(f)) => Ex::Field(v, text(f, src).to_owned()),
                _ => Ex::Other,
            },
            "generic_function" => {
                // `x.asInstanceOf[T]`; `f[T]` without arguments is its function
                let Some(f) = node.child_by_field_name("function") else { return Ex::Other };
                if let Some(name) = f.child_by_field_name("field").filter(|_| f.kind() == "field_expression") {
                    if text(name, src) == "asInstanceOf" {
                        let args = node.child_by_field_name("type_arguments").map(named_children).unwrap_or_default();
                        return args.first().map_or(Ex::Other, |t| Ex::Cast(written_type(*t, src)));
                    }
                }
                Ex::Same(f)
            }
            "infix_expression" => match (node.child_by_field_name("left"), node.child_by_field_name("operator"), node.child_by_field_name("right")) {
                (Some(l), Some(o), Some(right)) => {
                    let args = Args::of(if right.kind() == "tuple_expression" { named_children(right) } else { vec![right] });
                    if o.kind() == "identifier" {
                        Ex::Call(Call { receiver: Some(Receiver::Node(l)), name: text(o, src).to_owned(), args })
                    } else {
                        Ex::Operator(l, text(o, src).to_owned(), args)
                    }
                }
                _ => Ex::Other,
            },
            "call_expression" => {
                let Some(mut f) = node.child_by_field_name("function") else { return Ex::Other };
                let args = match node.child_by_field_name("arguments") {
                    Some(a) if a.kind() == "arguments" => arguments(a),
                    Some(_) => Args::count(1),
                    None => Args::count(0),
                };
                if f.kind() == "generic_function" {
                    match f.child_by_field_name("function") {
                        Some(inner) => f = inner,
                        None => return Ex::Other,
                    }
                }
                match f.kind() {
                    "identifier" if text(f, src) == "this" => Ex::Delegate(false, None, args),
                    "identifier" if text(f, src) != "super" => Ex::Call(Call { receiver: None, name: text(f, src).to_owned(), args }),
                    "field_expression" => match (f.child_by_field_name("value"), f.child_by_field_name("field")) {
                        (Some(v), Some(name)) => {
                            let receiver = if is_super(v, src) { Receiver::Super } else { Receiver::Node(v) };
                            Ex::Call(Call { receiver: Some(receiver), name: text(name, src).to_owned(), args })
                        }
                        _ => Ex::Other,
                    },
                    // `f(…)(…)`: the `apply` of what the call gives
                    "call_expression" | "parenthesized_expression" => Ex::Apply(f, args),
                    _ => Ex::Other,
                }
            }
            _ => Ex::Other,
        }
    }

    fn call_at<'t>(&self, name: Node<'t>, src: &Source<'t>) -> Option<Node<'t>> {
        let mut n = name;
        let parent = src.parent(n)?;
        if parent.kind() == "infix_expression" {
            return (parent.child_by_field_name("operator")?.id() == n.id()).then_some(parent);
        }
        // `new T`, `new T[A]`, `new a.T`
        let mut t = name;
        while let Some(p) = src.parent(t).filter(|p| matches!(p.kind(), "instance_expression" | "extends_clause" | "generic_type" | "stable_type_identifier")) {
            if matches!(p.kind(), "instance_expression" | "extends_clause") {
                return Some(p);
            }
            t = p;
        }
        if parent.kind() == "field_expression" {
            if parent.child_by_field_name("field")?.id() != n.id() {
                return None;
            }
            n = parent;
        }
        if let Some(p) = src.parent(n).filter(|p| p.kind() == "generic_function") {
            n = p;
        }
        match src.parent(n) {
            Some(p) if p.kind() == "call_expression" && p.child_by_field_name("function").is_some_and(|f| f.id() == n.id()) => Some(p),
            _ => (n.id() != name.id()).then_some(n),
        }
    }

    fn eligible(&self, site: &Value) -> bool {
        !matches!(site["reason"].as_str(), Some("synthetic_overload" | "wildcard_ambiguity" | "no_matching_overload"))
    }

    fn binds<'t>(&self, parent: Node<'t>, child: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        let mut out = Vec::new();
        let opaque = |names: Vec<String>, out: &mut Vec<Bind<'t>>| out.extend(names.into_iter().map(|name| Bind { name, how: How::Opaque }));
        match parent.kind() {
            "block" | "indented_block" | "case_clause" | "compilation_unit" => {
                if parent.kind() == "case_clause" {
                    if let Some(p) = parent.child_by_field_name("pattern").filter(|p| p.end_byte() <= child.start_byte()) {
                        match (p.kind(), p.child_by_field_name("pattern"), p.child_by_field_name("type")) {
                            ("typed_pattern", Some(n), Some(t)) if n.kind() == "identifier" => {
                                out.push(Bind { name: text(n, src).to_owned(), how: How::Typed(written_type(t, src), t) });
                            }
                            // `o match { case Some(n) => … }`
                            ("case_class_pattern", Some(n), Some(t)) if n.kind() == "identifier" && text(t, src) == "Some" && named_children(p).len() == 2 => {
                                let matched = src.parent(parent).and_then(|b| src.parent(b)).filter(|m| m.kind() == "match_expression").and_then(|m| m.child_by_field_name("value"));
                                out.push(Bind { name: text(n, src).to_owned(), how: matched.map_or(How::Opaque, How::Element) });
                            }
                            _ => opaque(patterns(p, src), &mut out),
                        }
                    }
                }
                for s in named_children(parent) {
                    // a local `def` is visible in the whole block, a value after its definition
                    match s.kind() {
                        "function_definition" if parent.kind() != "compilation_unit" => {
                            out.extend(s.child_by_field_name("name").map(|n| Bind { name: text(n, src).to_owned(), how: How::Function(line(s), takes_arguments(s)) }));
                        }
                        "val_definition" | "var_definition" if s.end_byte() <= child.start_byte() || parent.kind() == "compilation_unit" && s.id() != child.id() => {
                            let (Some(p), ty) = (s.child_by_field_name("pattern"), s.child_by_field_name("type")) else { continue };
                            if p.kind() != "identifier" {
                                match s.child_by_field_name("value") {
                                    Some(v) => out.extend(components(p, v, false, src)),
                                    None => opaque(patterns(p, src), &mut out),
                                }
                                continue;
                            }
                            let how = match (ty, s.child_by_field_name("value")) {
                                (Some(t), _) => How::Typed(written_type(t, src), t),
                                (None, Some(v)) => How::Init(v),
                                _ => How::Opaque,
                            };
                            out.push(Bind { name: text(p, src).to_owned(), how });
                        }
                        "object_definition" if parent.kind() != "compilation_unit" => {
                            opaque(s.child_by_field_name("name").map(|n| text(n, src).to_owned()).into_iter().collect(), &mut out);
                        }
                        _ => {}
                    }
                }
            }
            // `extends Base(p.m())`: the parameters of the class
            k if TYPES.contains(&k) && child.kind() == "extends_clause" => {
                for list in named_children(parent).into_iter().filter(|c| c.kind() == "class_parameters") {
                    for p in named_children(list).into_iter().filter(|p| p.kind() == "class_parameter") {
                        let Some(n) = p.child_by_field_name("name") else { continue };
                        let how = p.child_by_field_name("type").map_or(How::Opaque, |t| How::Typed(written_type(t, src), t));
                        out.push(Bind { name: text(n, src).to_owned(), how });
                    }
                }
            }
            "function_definition" | "function_declaration" => {
                let mut cursor = parent.walk();
                for list in parent.children_by_field_name("parameters", &mut cursor).filter(|l| l.kind() == "parameters") {
                    for p in named_children(list).into_iter().filter(|p| p.kind() == "parameter") {
                        let Some(n) = p.child_by_field_name("name") else { continue };
                        let how = p.child_by_field_name("type").map_or(How::Opaque, |t| How::Typed(written_type(t, src), t));
                        out.push(Bind { name: text(n, src).to_owned(), how });
                    }
                }
            }
            "lambda_expression" => {
                let Some(p) = parent.child_by_field_name("parameters").filter(|p| p.id() != child.id()) else { return out };
                for (i, b) in (if p.kind() == "bindings" { named_children(p) } else { vec![p] }).into_iter().enumerate() {
                    match (b.child_by_field_name("name"), b.child_by_field_name("type")) {
                        (Some(n), Some(t)) => out.push(Bind { name: text(n, src).to_owned(), how: How::Typed(written_type(t, src), t) }),
                        _ => match &patterns(b, src)[..] {
                            [name] => out.push(Bind { name: name.clone(), how: How::Parameter(parent, i) }),
                            names => opaque(names.to_vec(), &mut out),
                        },
                    }
                }
            }
            "for_expression" | "enumerators" => {
                let list = if parent.kind() == "enumerators" { Some(parent) } else {
                    // the field also covers the parentheses
                    child_of_kind(parent, &["enumerators"]).filter(|e| e.id() != child.id())
                };
                for e in list.map(named_children).unwrap_or_default() {
                    if e.kind() != "enumerator" || e.end_byte() > child.start_byte() {
                        continue;
                    }
                    let parts = named_children(e);
                    let (Some(p), Some(v)) = (parts.first(), parts.get(1)) else { continue };
                    if p.kind() != "identifier" {
                        out.extend(components(*p, *v, has_token(e, "<-"), src));
                        continue;
                    }
                    let how = if has_token(e, "<-") { How::Element(*v) } else { How::Init(*v) };
                    out.push(Bind { name: text(*p, src).to_owned(), how });
                }
            }
            _ => {}
        }
        out
    }

    fn written(&self, written: &str) -> Option<Written> {
        let t = written.trim().trim_start_matches("=>").trim();
        if t == "this.type" {
            return Some(Written { name: "Self".to_owned(), ..Written::default() });
        }
        if t.contains("=>") || t.contains(" with ") || t.contains(" | ") || t.contains(" & ") || t.ends_with('*') || t.ends_with(".type") || t.contains('#') {
            return None;
        }
        if let Some(inner) = t.strip_prefix('(').and_then(|i| i.strip_suffix(')')) {
            let parts = split_top(inner, ',');
            return if parts.len() == 1 { self.written(inner) } else { Some(Written { name: TUPLE.to_owned(), args: parts.into_iter().map(|p| self.written(p).unwrap_or_default()).collect(), optional: false }) };
        }
        generic(t, '[', ']', &|a| self.written(a))
    }

    fn is_library(&self, ty: &str) -> bool {
        LIBRARY.contains(&ty) || ty == TUPLE
    }

    fn literal(&self, node: Node, src: &Source) -> Option<&'static str> {
        Some(match node.kind() {
            "integer_literal" if text(node, src).ends_with(['L', 'l']) => "Long",
            "integer_literal" => "Int",
            "floating_point_literal" => "Double",
            "string" | "interpolated_string_expression" => "String",
            "boolean_literal" => "Boolean",
            "character_literal" => "Char",
            _ => return None,
        })
    }

    fn widens(&self, from: &str, to: &str) -> bool {
        matches!((from, to), ("Int", "Long" | "Float" | "Double") | ("Long", "Float" | "Double") | ("Float", "Double"))
    }

    fn item_closure(&self, _ty: &str, member: &str) -> bool {
        CLOSURES.contains(&member)
    }

    fn call_operator(&self, index: bool) -> Option<&'static str> {
        (!index).then_some("apply")
    }

    fn indexed(&self, ty: &str) -> Option<LibraryResult> {
        match ty {
            "Map" => Some(LibraryResult::Arg(1, false)),
            "Option" | "Some" | "Try" | "Set" | "Iterator" | "Iterable" => None,
            _ if ty == TUPLE || ty == ENTRY => None,
            _ => Some(LibraryResult::Arg(0, false)),
        }
    }

    /// The implicit classes a wildcard import, an import by name or the file itself brings in.
    fn implicit_classes(&self, ws: &Workspace, name: &str, at: &At) -> Vec<(Rc<Unit>, usize)> {
        let mut owners: Vec<String> = at.unit.imports.iter().filter(|i| i.wildcard).map(|i| i.path.clone()).collect();
        owners.extend(at.outers.iter().cloned());
        let packages: Vec<String> = at.unit.packages.iter().cloned().chain([String::new()]).collect();
        let named: Vec<&String> = at.unit.imports.iter().filter(|i| !i.wildcard).map(|i| &i.path).collect();
        ws.members_named(name).into_iter().filter(|(u, i)| {
            let d = &u.types[*i];
            let absolute = |p: &str| packages.iter().any(|k| if k.is_empty() { p == d.outers.first().map_or("", String::as_str) } else { format!("{k}.{p}") == d.outers.first().map_or("", String::as_str) });
            d.implicit_of.is_some() && (owners.iter().any(|o| absolute(o)) || named.iter().any(|n| d.fqn == **n || packages.iter().any(|k| d.fqn == format!("{k}.{n}"))))
        }).collect()
    }

    fn element(&self, ty: &str) -> Option<usize> {
        (LIBRARY.contains(&ty) && ty != "Map").then_some(0)
    }

    fn library(&self, ty: &str, member: &str) -> Option<LibraryResult> {
        let one = match ty {
            // the value given instead may be of another type
            "Option" | "Some" | "Try" if member == "getOrElse" => return Some(LibraryResult::ArgOr(0)),
            _ if member == "orElse" => return Some(LibraryResult::SameOr),
            "Option" | "Some" | "Try" => matches!(member, "get" | "orNull"),
            "Map" => return (member == "apply").then_some(LibraryResult::Arg(1, false)),
            _ if ty == TUPLE || ty == ENTRY => return member.strip_prefix('_').and_then(|n| n.parse::<usize>().ok()).filter(|n| *n > 0).map(|n| LibraryResult::Arg(n - 1, false)),
            _ => matches!(member, "head" | "last" | "next" | "max" | "min"),
        };
        if one {
            return Some(LibraryResult::Arg(0, false));
        }
        matches!(member, "filter" | "filterNot" | "reverse" | "tail" | "init" | "sorted" | "sortBy" | "sortWith" | "take" | "drop" | "distinct" | "takeWhile" | "dropWhile")
            .then_some(LibraryResult::Same)
    }

    /// From the inside out: the imports of the blocks around, the types around with what they inherit, the types of the
    /// file, its imports by name, then by wildcard, the packages. What a supertype or a wildcard import outside the
    /// repository may bring ends the search.
    fn lookup(&self, ws: &Workspace, name: &str, at: &At, object: bool) -> Option<Rc<TypeInfo>> {
        let get = |fqn: &str| ws.exists(fqn, object).then(|| ws.by_fqn(fqn, object, false));
        if let Some(root) = name.strip_prefix("_root_.") {
            return get(root)?;
        }
        let first = name.split('.').next()?;
        if at.unit.opaque_types.contains(first) {
            return None;
        }
        // the qualified name of a declaration of this file
        if name.contains('.') && at.unit.types.iter().any(|t| t.fqn == name && (t.kind == Kind::Object) == object) {
            return ws.by_fqn(name, object, false);
        }
        let mut packages = at.unit.packages.clone();
        packages.push(String::new());
        // an imported path is absolute or relative to a package of the file
        let absolute = |path: &str| packages.iter().map(|p| join(p, path)).find_map(|fqn| get(&fqn));
        let rest = &name[first.len()..];
        // the import of the block around (`Some(None)`: it may bring the name from outside the repository)
        let brought = |i: &Import| -> Option<Option<Rc<TypeInfo>>> {
            if i.alias.as_deref() == Some(first) {
                return Some(absolute(&format!("{}{rest}", i.path))?);
            }
            if !i.wildcard || i.hide.iter().any(|h| h == first) {
                return None;
            }
            let base = expanded(&at.unit, &i.path);
            absolute(&format!("{base}.{name}")).or_else(|| (!known(ws, &packages, &base) && outside_names::package_declares("scala", &base, first)).then_some(None))
        };
        let mut block: Option<Option<Rc<TypeInfo>>> = None;
        for i in at.unit.imports.iter().filter(|i| i.scope.is_some()) {
            let (from, to) = i.scope?;
            let holds = at.pos.is_none_or(|p| from <= p && p < to);
            let Some(found) = holds.then(|| if i.alias.as_deref() == Some(first) { Some(absolute(&format!("{}{rest}", i.path)).flatten()) } else { brought(i) }).flatten() else { continue };
            // the place is not known, or two imports bring the name
            if at.pos.is_none() || block.is_some() {
                return None;
            }
            block = Some(found);
        }
        for (k, outer) in at.outers.iter().enumerate() {
            let own = get(&format!("{outer}.{name}"));
            if let Some(found) = own {
                return if block.is_some() { None } else { found };
            }
            if block.is_some() {
                continue;
            }
            let Some(d) = at.unit.types.iter().find(|t| t.fqn == *outer && t.kind != Kind::Alias) else { continue };
            match self.inherited_type(ws, &at.unit, d, name, object, &mut HashSet::from([format!("{k}{outer}")])) {
                Inherited::None => {}
                Inherited::One(t) => return Some(t),
                Inherited::Unknown => return None,
            }
        }
        if let Some(found) = block {
            return found;
        }
        for p in &packages {
            let fqn = join(p, name);
            if at.unit.types.iter().any(|t| !t.local && t.fqn == fqn && (t.kind == Kind::Object) == object) {
                return get(&fqn)?;
            }
        }
        let file = || at.unit.imports.iter().filter(|i| i.scope.is_none());
        let explicit: BTreeSet<&str> = file().filter(|i| i.alias.as_deref() == Some(first)).map(|i| i.path.as_str()).collect();
        if !explicit.is_empty() {
            if explicit.len() > 1 {
                return None;
            }
            let path = explicit.into_iter().next()?;
            return absolute(&format!("{path}{rest}"))?;
        }
        let mut wild: Vec<Rc<TypeInfo>> = Vec::new();
        let mut outside = false;
        for i in file().filter(|i| i.wildcard) {
            match brought(i) {
                Some(Some(found)) => {
                    if !wild.iter().any(|w| w.key == found.key) {
                        wild.push(found);
                    }
                }
                Some(None) => outside = true,
                None => {}
            }
        }
        match wild.len() {
            // two wildcards that bring one name do not compile
            1 => return wild.pop(),
            0 => {}
            _ => return None,
        }
        if outside {
            return None;
        }
        packages.iter().filter(|p| !p.is_empty() || name.contains('.') || at.unit.packages.is_empty()).map(|p| join(p, name)).find_map(|fqn| get(&fqn))?
    }
}

/// The type a class inherits under a name.
enum Inherited {
    None,
    One(Rc<TypeInfo>),
    /// two, or a supertype outside the repository may have one
    Unknown,
}

fn join(p: &str, n: &str) -> String {
    if p.is_empty() { n.to_owned() } else { format!("{p}.{n}") }
}

/// The path of an import whose first name another import brings.
fn expanded(unit: &Unit, path: &str) -> String {
    let first = path.split('.').next().unwrap_or("");
    match unit.imports.iter().find(|x| x.alias.as_deref() == Some(first) && x.path != path) {
        Some(x) => format!("{}{}", x.path, &path[first.len()..]),
        None => path.to_owned(),
    }
}

/// A package or an object of the repository has this path, absolute or relative to a package of the file.
fn known(ws: &Workspace, packages: &[String], path: &str) -> bool {
    packages.iter().map(|p| join(p, path)).any(|fqn| ws.scopes.contains(&fqn) || ws.exists(&fqn, true) || ws.exists(&fqn, false))
}

impl Scala {
    fn inherited_type(&self, ws: &Workspace, unit: &Rc<Unit>, d: &TypeDecl, name: &str, object: bool, seen: &mut HashSet<String>) -> Inherited {
        let mut found: Option<Rc<TypeInfo>> = None;
        let mut at = At::new(unit.clone(), d.outers.clone());
        at.pos = Some(d.start);
        for written in d.mixins.iter().chain(&d.supers) {
            if UNIVERSAL.contains(&written.as_str()) {
                continue;
            }
            let Some(parent) = self.written(written).and_then(|w| self.lookup(ws, &w.name, &at, false)) else {
                let first = name.split('.').next().unwrap_or(name);
                if self.may_declare(written, first) || self.written(written).is_some_and(|w| ws.one_declares(&w.name, first, |m| m == first)) {
                    return Inherited::Unknown;
                }
                continue;
            };
            if !seen.insert(parent.key.clone()) {
                continue;
            }
            let fqn = format!("{}.{name}", parent.key);
            if ws.exists(&fqn, object) {
                match (ws.by_fqn(&fqn, object, false), &found) {
                    (Some(t), Some(f)) if t.key != f.key => return Inherited::Unknown,
                    (Some(t), _) => found = Some(t),
                    (None, _) => return Inherited::Unknown,
                }
                continue;
            }
            for (u, i) in &parent.parts {
                match self.inherited_type(ws, u, &u.types[*i], name, object, seen) {
                    Inherited::None => {}
                    Inherited::One(t) if found.as_ref().is_none_or(|f| f.key == t.key) => found = Some(t),
                    _ => return Inherited::Unknown,
                }
            }
        }
        found.map_or(Inherited::None, Inherited::One)
    }
}

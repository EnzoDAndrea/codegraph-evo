// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! PHP. A type name is qualified by the `use` clauses and the namespace of its file; the declaration
//! it names is proven as in the PHP resolver (the same file, or the only unconditional one of the repository for a
//! namespaced name). Variables live in their function: one assigned twice, captured by reference or tested with
//! `instanceof` has no type. `$this->m()` and `static::m()` stay open when a repository subclass may redefine `m`.
use super::*;

pub(super) struct Php;

const TYPES: &[&str] = &["class_declaration", "interface_declaration", "trait_declaration", "enum_declaration", "anonymous_class"];
const FUNCTIONS: &[&str] = &["method_declaration", "function_definition", "anonymous_function"];
const ARRAY: &str = "array";
const NAMES: &[&str] = &["name", "qualified_name", "namespace_name"];

/// The function a call names, in lower case; empty when it is not written. `None`: no call.
fn callee<'t>(call: Node<'t>, src: &Source<'t>) -> Option<String> {
    let name = match call.kind() {
        "object_creation_expression" => return Some("__construct".to_owned()),
        "anonymous_class" => return Some(String::new()),
        "function_call_expression" => call.child_by_field_name("function"),
        "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression" => call.child_by_field_name("name"),
        _ => return None,
    };
    Some(name.filter(|n| NAMES.contains(&n.kind())).map(|n| last_segment(text(n, src)).to_ascii_lowercase()).unwrap_or_default())
}

/// The function that takes this value as an argument, by reference or not: `` when it is not known, or one of the
/// language that takes it by reference.
fn taken_by<'t>(value: Node<'t>, src: &Source<'t>) -> Option<String> {
    let argument = src.parent(value).filter(|p| p.kind() == "argument")?;
    let list = src.parent(argument).filter(|p| p.kind() == "arguments")?;
    let name = callee(src.parent(list)?, src)?;
    let position = named_children(list).iter().position(|a| *a == argument)?;
    if codegraph_php::model::takes_value(src.parent(list)?, position, src) {
        return None;
    }
    let library = codegraph_php::model::BY_REFERENCE.iter().any(|(f, i)| *f == name && (*i == position || *i == 9 && position > 0));
    Some(if library { String::new() } else { name })
}

/// The first byte a statement of a loop may run at: the start of the loops around it in its function.
fn first_run<'t>(node: Node<'t>, src: &Source<'t>) -> usize {
    let mut from = node.start_byte();
    let mut n = node;
    while let Some(p) = src.parent(n).filter(|p| !FUNCTIONS.contains(&p.kind())) {
        if matches!(p.kind(), "while_statement" | "do_statement" | "for_statement" | "foreach_statement") {
            from = p.start_byte();
        }
        n = p;
    }
    from
}

fn variables(node: Node, src: &Source) -> Vec<String> {
    names_in(node, src, &["variable_name"])
}

fn child_names(node: Node, src: &Source) -> Vec<String> {
    named_children(node).into_iter().filter(|c| NAMES.contains(&c.kind())).map(|c| text(c, src).to_owned()).collect()
}

fn property_name(node: Node, src: &Source) -> String {
    text(node, src).trim_start_matches('$').to_owned()
}

/// `$x instanceof T`: (variable, class).
fn instance_test<'t>(node: Node<'t>, src: &Source<'t>) -> Option<(String, Node<'t>)> {
    let (left, right) = (node.child_by_field_name("left")?, node.child_by_field_name("right")?);
    (node.kind() == "binary_expression" && has_token(node, "instanceof") && left.kind() == "variable_name").then(|| (text(left, src).to_owned(), right))
}

/// The variables a node binds or may change: assignments, loops, `catch`, references, arguments passed by reference to a
/// closure or captured by reference.
fn assigned_in(node: Node, src: &Source) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "assignment_expression" | "augmented_assignment_expression" => {
                if let Some(l) = n.child_by_field_name("left").filter(|l| matches!(l.kind(), "variable_name" | "list_literal" | "array_creation_expression")) {
                    out.extend(if l.kind() == "variable_name" { vec![text(l, src).to_owned()] } else { variables(l, src) });
                }
            }
            "reference_assignment_expression" | "global_declaration" | "unset_statement" | "by_ref" => out.extend(variables(n, src)),
            "static_variable_declaration" | "catch_clause" => out.extend(n.child_by_field_name("name").map(|c| text(c, src).to_owned())),
            "foreach_statement" => {
                let body = n.child_by_field_name("body").map_or(usize::MAX, |b| b.start_byte());
                named_children(n).into_iter().skip(1).filter(|c| c.start_byte() < body).for_each(|c| out.extend(variables(c, src)));
            }
            _ => {}
        }
        // a closure assigns its own variables, but for the ones it takes by reference
        if n.kind() == "anonymous_function" {
            stack.extend(named_children(n).into_iter().chain(n.child_by_field_name("parameters").map(named_children).unwrap_or_default()).filter(|c| c.kind() == "anonymous_function_use_clause"));
        } else {
            stack.extend(named_children(n));
        }
    }
    out
}

fn visibility(node: Node, src: &Source) -> Vis {
    match child_of_kind(node, &["visibility_modifier"]).map(|v| text(v, src)) {
        Some("private") => Vis::Private,
        Some("protected") => Vis::Protected,
        _ => Vis::Public,
    }
}

impl Php {
    /// The bindings a destructuring statement makes, by position.
    fn scope_of<'t>(&self, statement: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        let Some(a) = statement.named_child(0) else { return Vec::new() };
        let (Some(l), Some(r)) = (a.child_by_field_name("left"), a.child_by_field_name("right")) else { return Vec::new() };
        named_children(l).into_iter().enumerate().flat_map(|(i, p)| {
            let p = if p.kind() == "array_element_initializer" && p.named_child_count() == 1 { p.named_child(0).unwrap_or(p) } else { p };
            if p.kind() == "variable_name" {
                vec![Bind { name: text(p, src).to_owned(), how: How::Component(r, i, false) }]
            } else {
                variables(p, src).into_iter().map(|name| Bind { name, how: How::Opaque }).collect()
            }
        }).collect()
    }

    fn method(&self, node: Node, src: &Source) -> Option<Method> {
        let name = node.child_by_field_name("name")?;
        Some(Method {
            name: text(name, src).to_owned(),
            line: line(node),
            name_line: line(name),
            arity: Some((0, usize::MAX)),
            vis: visibility(node, src),
            result: node.child_by_field_name("return_type").map(|t| text(t, src).to_owned()),
            value: self.returned(node, src),
            is_static: child_of_kind(node, &["static_modifier"]).is_some(),
            has_body: node.child_by_field_name("body").is_some(),
            is_ctor: text(name, src) == "__construct",
            ..Method::default()
        })
    }

    /// The construction every `return` of a function gives, closures left out.
    fn returned(&self, node: Node, src: &Source) -> Option<Init> {
        let mut found: Option<Init> = None;
        let mut stack: Vec<Node> = node.child_by_field_name("body").into_iter().collect();
        while let Some(n) = stack.pop() {
            if n.kind() == "return_statement" {
                let value = init_of(self, n.named_child(0)?, src);
                if value == Init::Unknown || found.as_ref().is_some_and(|f| *f != value) {
                    return None;
                }
                found = Some(value);
            }
            if n.kind() == "yield_expression" {
                return None;
            }
            if !matches!(n.kind(), "anonymous_function" | "arrow_function" | "anonymous_class") {
                stack.extend(named_children(n));
            }
        }
        found
    }

    fn declaration(&self, node: Node, src: &Source, namespace: &str, conditional: bool) -> Option<TypeDecl> {
        // a class without a name is told apart by its place
        let (name, simple) = match node.child_by_field_name("name") {
            Some(n) => (n, text(n, src).to_owned()),
            None => (node, format!("class@{}", node.start_byte())),
        };
        let mut d = TypeDecl {
            fqn: if namespace.is_empty() { simple.clone() } else { format!("{namespace}\\{simple}") },
            name: simple,
            kind: if node.kind() == "interface_declaration" { Kind::Interface } else { Kind::Class },
            start: node.start_byte(),
            line: line(node),
            name_line: line(name),
            private: conditional,
            ..TypeDecl::default()
        };
        for c in named_children(node) {
            if matches!(c.kind(), "base_clause" | "class_interface_clause") {
                d.supers.extend(child_names(c, src));
                if c.kind() == "base_clause" && d.kind == Kind::Class {
                    d.superclasses = d.supers.len();
                }
            }
        }
        d.writes = self.writes(node, src);
        for m in node.child_by_field_name("body").map(named_children).unwrap_or_default() {
            match m.kind() {
                "use_declaration" => {
                    d.mixins.extend(child_names(m, src));
                    // `insteadof` and `as` rules rename and choose members
                    for r in child_of_kind(m, &["use_list"]).map(named_children).unwrap_or_default() {
                        let first = r.named_child(0);
                        let (from, method) = match first.filter(|f| f.kind() == "class_constant_access_expression") {
                            Some(f) => (f.named_child(0).map(|t| text(t, src).to_owned()), f.named_child(1)),
                            None => (None, first),
                        };
                        let Some(method) = method.map(|m| text(m, src).to_owned()) else { continue };
                        let rest: Vec<String> = named_children(r).into_iter().skip(1).filter(|c| c.kind() == "name" || c.kind() == "qualified_name").map(|c| text(c, src).to_owned()).collect();
                        if r.kind() == "use_instead_of_clause" {
                            d.rules.push(Rule { from, method, alias: None, instead_of: rest });
                        } else if let Some(alias) = rest.last().cloned() {
                            d.rules.push(Rule { from, method, alias: Some(alias), instead_of: Vec::new() });
                        }
                    }
                }
                "enum_case" => {
                    if let Some(n) = m.child_by_field_name("name") {
                        // an anonymous declaration has no name to write
                        d.fields.push(Field { name: text(n, src).to_owned(), ty: Some(d.name.clone()), ..Field::default() });
                    }
                }
                "property_declaration" => {
                    let ty = m.child_by_field_name("type").map(|t| text(t, src).to_owned());
                    for e in named_children(m).into_iter().filter(|e| e.kind() == "property_element") {
                        if let Some(n) = e.child_by_field_name("name") {
                            // an untyped private property holds what the class assigns to it
                            let vis = visibility(m, src);
                            if ty.is_none() && vis == Vis::Private && e.child_by_field_name("default_value").is_none_or(|v| v.kind() == "null") {
                                d.fields.extend(self.assigned(node, &property_name(n, src), src));
                                continue;
                            }
                            d.fields.push(Field { name: property_name(n, src), ty: ty.clone(), vis, ..Field::default() });
                        }
                    }
                }
                "method_declaration" => {
                    d.methods.extend(self.method(m, src));
                    for p in m.child_by_field_name("parameters").map(named_children).unwrap_or_default() {
                        if let Some(n) = p.child_by_field_name("name").filter(|_| p.kind() == "property_promotion_parameter") {
                            let vis = p.child_by_field_name("visibility").map_or(visibility(p, src), |v| if text(v, src) == "private" { Vis::Private } else { Vis::Public });
                            d.fields.push(Field { name: property_name(n, src), ty: p.child_by_field_name("type").map(|t| text(t, src).to_owned()), vis, ..Field::default() });
                        }
                    }
                }
                _ => {}
            }
        }
        Some(d)
    }

    /// The property a member access names; `*` when the name is computed.
    fn property(&self, node: Node, src: &Source) -> Option<String> {
        let name = node.child_by_field_name("name").filter(|_| matches!(node.kind(), "member_access_expression" | "nullsafe_member_access_expression"))?;
        Some(if name.kind() == "name" { text(name, src).to_owned() } else { "*".to_owned() })
    }

    /// The properties under a node that is written, taken by reference or unset.
    fn properties_in(&self, node: Node, src: &Source, out: &mut Vec<String>) {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            out.extend(self.property(n, src));
            stack.extend(named_children(n));
        }
    }

    /// The properties a class writes on any object, whatever the form.
    fn writes(&self, class: Node, src: &Source) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![class];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "assignment_expression" | "augmented_assignment_expression" => n.child_by_field_name("left").into_iter().for_each(|l| self.properties_in(l, src, &mut out)),
                "reference_assignment_expression" | "by_ref" | "update_expression" => self.properties_in(n, src, &mut out),
                "foreach_statement" => {
                    let body = n.child_by_field_name("body").map_or(usize::MAX, |b| b.start_byte());
                    named_children(n).into_iter().skip(1).filter(|c| c.start_byte() < body).for_each(|c| self.properties_in(c, src, &mut out));
                }
                _ => {}
            }
            stack.extend(named_children(n));
        }
        out.sort();
        out.dedup();
        out
    }

    /// What a class gives an untyped property, one field for each place that may write it: `$this->name = e` gives `e`, any
    /// other form is not known; a property given to a function may be taken by reference.
    fn assigned(&self, class: Node, name: &str, src: &Source) -> Vec<Field> {
        let mut out = Vec::new();
        let mut push = |init: Init| out.push(Field { name: name.to_owned(), init: Some(init), vis: Vis::Private, ..Field::default() });
        let mut stack = vec![class];
        while let Some(n) = stack.pop() {
            let named = |node: Node| {
                let mut names = Vec::new();
                self.properties_in(node, src, &mut names);
                names.iter().any(|x| x == name || x == "*")
            };
            match n.kind() {
                "assignment_expression" => {
                    if let Some(l) = n.child_by_field_name("left") {
                        let own = matches!(self.expr(l, src), Ex::Field(o, f) if f == name && text(o, src) == "$this");
                        match n.child_by_field_name("right") {
                            Some(v) if own && v.kind() == "null" => {}
                            Some(v) if own => push(init_of(self, v, src)),
                            _ if own || named(l) => push(Init::Unknown),
                            _ => {}
                        }
                    }
                }
                "augmented_assignment_expression" => {
                    if n.child_by_field_name("left").is_some_and(named) {
                        push(Init::Unknown);
                    }
                }
                "reference_assignment_expression" | "by_ref" | "update_expression" => {
                    if named(n) {
                        push(Init::Unknown);
                    }
                }
                "foreach_statement" => {
                    let body = n.child_by_field_name("body").map_or(usize::MAX, |b| b.start_byte());
                    if named_children(n).into_iter().skip(1).filter(|c| c.start_byte() < body).any(named) {
                        push(Init::Unknown);
                    }
                }
                "member_access_expression" if self.property(n, src).is_some_and(|p| p == name || p == "*") => {
                    if let Some(callee) = taken_by(n, src) {
                        push(Init::Passed(callee));
                    }
                }
                _ => {}
            }
            stack.extend(named_children(n));
        }
        out
    }

    /// The parameters of a function: every assignment before a use is met first, on the way from the use to here.
    fn scope<'t>(&self, function: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        let mut all: BTreeMap<String, Vec<How<'t>>> = BTreeMap::new();
        for p in function.child_by_field_name("parameters").map(named_children).unwrap_or_default() {
            let Some(n) = p.child_by_field_name("name") else { continue };
            let how = match p.child_by_field_name("type") {
                Some(t) if p.kind() != "variadic_parameter" => How::Typed(text(t, src).to_owned(), t),
                _ => How::Opaque,
            };
            all.entry(text(n, src).to_owned()).or_default().push(how);
        }
        all.into_iter().map(|(name, mut hows)| Bind { name, how: if hows.len() == 1 { hows.pop().unwrap_or(How::Opaque) } else { How::Opaque } }).collect()
    }
}

/// the functions of the library with a callable among their arguments, and its position.
const CALLABLES: &[(&str, usize)] = &[
    ("array_map", 0), ("array_filter", 1), ("array_reduce", 1), ("array_walk", 1), ("array_walk_recursive", 1), ("usort", 1), ("uasort", 1), ("uksort", 1),
    ("iterator_apply", 1), ("preg_replace_callback", 1), ("spl_autoload_register", 0), ("register_shutdown_function", 0), ("set_error_handler", 0),
    ("set_exception_handler", 0), ("ob_start", 0), ("array_udiff", 2), ("array_uintersect", 2), ("array_diff_ukey", 2),
];

impl Syntax for Php {
    fn function_value<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Option<Call<'t>> {
        // the callable a function of the library takes: `'ns\\f'`, `'C::m'`, `[$object, 'm']`, `[C::class, 'm']`
        let argument = src.parent(node).filter(|p| p.kind() == "argument")?;
        let list = src.parent(argument)?;
        let call = src.parent(list).filter(|c| c.kind() == "function_call_expression")?;
        let position = named_children(list).iter().position(|a| *a == argument)?;
        let function = text(call.child_by_field_name("function")?, src).trim_start_matches('\\').to_ascii_lowercase();
        if !CALLABLES.contains(&(function.as_str(), position)) {
            return None;
        }
        match node.kind() {
            "string" => {
                let name = text(node, src).trim_matches('\'').replace("\\\\", "\\");
                match name.split_once("::") {
                    Some((class, method)) => Some(Call { receiver: Some(Receiver::Type(format!("\\{}", class.trim_start_matches('\\')))), name: method.to_owned(), args: Args::default() }),
                    None => Some(Call { receiver: None, name: format!("\\{}", name.trim_start_matches('\\')), args: Args::default() }),
                }
            }
            "array_creation_expression" => {
                let items = named_children(node);
                let [object, method] = items[..] else { return None };
                let (object, method) = (object.named_child(0)?, method.named_child(0).filter(|m| m.kind() == "string")?);
                let receiver = if object.kind() == "class_constant_access_expression" {
                    Receiver::Type(text(object.named_child(0)?, src).to_owned())
                } else if text(object, src) == "$this" {
                    Receiver::This
                } else {
                    Receiver::Node(object)
                };
                Some(Call { receiver: Some(receiver), name: text(method, src).trim_matches('\'').to_owned(), args: Args::default() })
            }
            _ => None,
        }
    }

    fn language(&self) -> &'static str {
        "php"
    }

    fn grammar(&self) -> Language {
        codegraph_php::tree_sitter_language()
    }

    fn type_kinds(&self) -> &'static [&'static str] {
        TYPES
    }

    /// In a trait `$this` is the class that uses it.
    fn foreign_self(&self, node: Node) -> bool {
        node.kind() == "trait_declaration"
    }

    /// `new class($x) { … }`: the arguments are of the code around.
    fn inside(&self, child: Node) -> bool {
        child.kind() != "arguments"
    }

    fn closed_scope(&self, node: Node) -> bool {
        matches!(node.kind(), "method_declaration" | "function_definition")
    }

    fn rewrites<'t>(&self, function: Node<'t>, src: &Source<'t>) -> Vec<Rewrite> {
        let mut out = Vec::new();
        let mut stack = vec![function];
        while let Some(n) = stack.pop() {
            let from = |n: Node<'t>| first_run(n, src);
            match n.kind() {
                // variables written by a name that is not here
                "dynamic_variable_name" | "include_expression" | "include_once_expression" | "require_expression" | "require_once_expression" => out.push(Rewrite { variable: None, callee: None, from: from(n), once: Some(n.start_byte()), only: Vec::new() }),
                "function_call_expression" if matches!(callee(n, src).as_deref(), Some("extract" | "parse_str" | "mb_parse_str" | "eval")) => out.push(Rewrite { variable: None, callee: None, from: from(n), once: Some(n.start_byte()), only: Vec::new() }),
                "variable_name" => {
                    if let Some(callee) = taken_by(n, src) {
                        out.push(Rewrite { variable: Some(text(n, src).to_owned()), callee: Some(callee), from: from(n), once: None, only: Vec::new() });
                    }
                }
                // from here on another name, another function or the turn before writes it too
                "by_ref" | "reference_assignment_expression" | "global_declaration" | "static_variable_declaration" => {
                    out.extend(variables(n, src).into_iter().map(|v| Rewrite { variable: Some(v), callee: Some(String::new()), from: from(n), once: None, only: Vec::new() }));
                }
                _ => {}
            }
            stack.extend(named_children(n));
        }
        out
    }

    fn rebinds_self<'t>(&self, closure: Node<'t>, src: &Source<'t>, ws: &Workspace) -> bool {
        if !matches!(closure.kind(), "anonymous_function" | "arrow_function") {
            return false;
        }
        const BINDERS: &[&str] = &["bind", "bindto", "call", "macro", "mixin"];
        let mut n = closure;
        while let Some(p) = src.parent(n).filter(|p| p.kind() == "parenthesized_expression") {
            n = p;
        }
        let Some(parent) = src.parent(n) else { return false };
        match parent.kind() {
            // `(function () { … })->call($o)`
            "member_call_expression" => callee(parent, src).is_none_or(|c| c.is_empty() || BINDERS.contains(&c.as_str())),
            "argument" => match src.parent(parent).and_then(|l| src.parent(l)).and_then(|c| callee(c, src)) {
                Some(c) => c.is_empty() || BINDERS.contains(&c.as_str()) || ws.rebinding(&c),
                None => false,
            },
            // `$f = function () { … }; $f->bindTo($o)`
            "assignment_expression" => {
                let Some(name) = parent.child_by_field_name("left").map(|l| text(l, src)) else { return false };
                let mut top = parent;
                while let Some(p) = src.parent(top) {
                    top = p;
                    if self.closed_scope(p) {
                        break;
                    }
                }
                let body = text(top, src).to_ascii_lowercase();
                let name = name.to_ascii_lowercase();
                [format!("{name}->bindto"), format!("{name}->call("), format!("bind({name}")].iter().any(|w| body.contains(w.as_str()))
            }
            _ => false,
        }
    }

    fn keeps_elements<'t>(&self, used: Node<'t>, src: &Source<'t>) -> Option<bool> {
        if used.kind() != "variable_name" {
            return Some(true);
        }
        // `$x`, `$x[0]`, `$x[0][1]`
        let mut n = used;
        while let Some(p) = src.parent(n).filter(|p| p.kind() == "subscript_expression" && p.named_child(0) == Some(n)) {
            n = p;
        }
        let element = n != used;
        let Some(parent) = src.parent(n) else { return Some(true) };
        Some(match parent.kind() {
            "assignment_expression" => !element || parent.child_by_field_name("left") != Some(n),
            "augmented_assignment_expression" => parent.child_by_field_name("left") != Some(n),
            "reference_assignment_expression" | "by_ref" | "list_literal" => false,
            // `foreach ($x as &$y)`
            "foreach_statement" => parent.named_child(0) != Some(n) || child_of_kind(parent, &["by_ref"]).is_none() && !named_children(parent).iter().any(|c| c.kind() == "pair" && child_of_kind(*c, &["by_ref"]).is_some()),
            "argument" => taken_by(n, src).is_none_or(|c| !c.is_empty()),
            _ => true,
        })
    }

    fn same_name(&self, a: &str, b: &str) -> bool {
        a.eq_ignore_ascii_case(b)
    }

    fn call_operator(&self, index: bool) -> Option<&'static str> {
        Some(if index { "offsetGet" } else { "__invoke" })
    }

    fn is_library(&self, ty: &str) -> bool {
        ty == ARRAY
    }

    fn element(&self, ty: &str) -> Option<usize> {
        (ty == ARRAY).then_some(0)
    }

    fn by_reference(&self) -> bool {
        true
    }

    fn implicit_member(&self) -> bool {
        false
    }

    fn call_constructs(&self) -> bool {
        false
    }

    fn overloads(&self) -> bool {
        false
    }

    fn closed_self(&self) -> bool {
        true
    }

    fn static_members(&self) -> bool {
        false
    }

    fn eligible(&self, site: &Value) -> bool {
        matches!(site["reason"].as_str(), Some("dynamic_dispatch" | "external" | "undefined_method" | "trait_resolution" | "interface_dispatch" | "receiver_type_unproven" | "no_constructor" | "inherited_or_external"))
    }

    fn unit(&self, root: Node, src: &Source, _path: &str) -> Unit {
        let mut unit = Unit::default();
        let namespaces: Vec<Node> = named_children(root).into_iter().filter(|n| n.kind() == "namespace_definition").collect();
        if namespaces.len() > 1 {
            // the names of each namespace are not told apart
            return unit;
        }
        let namespace = namespaces.first().and_then(|n| n.child_by_field_name("name")).map(|n| text(n, src).to_owned()).unwrap_or_default();
        unit.packages.push(namespace.clone());
        let mut top = named_children(root);
        top.extend(namespaces.first().and_then(|n| n.child_by_field_name("body")).map(named_children).unwrap_or_default());
        let direct: HashSet<usize> = top.iter().map(|n| n.id()).collect();
        for n in &top {
            match n.kind() {
                "namespace_use_declaration" => {
                    let functions = |n: Node| has_token(n, "function") || has_token(n, "const");
                    if functions(*n) {
                        continue;
                    }
                    let base = child_of_kind(*n, &["namespace_name"]).map(|b| format!("{}\\", text(b, src).trim_start_matches('\\'))).unwrap_or_default();
                    let clauses = child_of_kind(*n, &["namespace_use_group"]).map_or_else(|| named_children(*n), named_children);
                    for c in clauses.into_iter().filter(|c| c.kind() == "namespace_use_clause" && !functions(*c)) {
                        let Some(path) = c.named_child(0) else { continue };
                        let path = format!("{base}{}", text(path, src).trim_start_matches('\\'));
                        let alias = c.child_by_field_name("alias").map_or_else(|| last_segment(&path).to_owned(), |a| text(a, src).to_owned());
                        unit.imports.push(Import { path, alias: Some(alias), ..Import::default() });
                    }
                }
                "function_definition" => unit.functions.extend(self.method(*n, src)),
                // `class_alias(\A\B::class, 'C\D');`
                "expression_statement" => {
                    let call = n.named_child(0).filter(|c| c.kind() == "function_call_expression" && c.child_by_field_name("function").is_some_and(|f| text(f, src).trim_start_matches('\\') == "class_alias"));
                    let args: Vec<Node> = call.and_then(|c| child_of_kind(c, &["arguments"])).map(named_children).unwrap_or_default().into_iter().filter_map(|a| a.named_child(0)).collect();
                    if let [target, alias] = args[..] {
                        let (target, alias) = (text(target, src), text(alias, src).trim_matches(['\'', '"']).replace("\\\\", "\\"));
                        if let Some(target) = target.strip_suffix("::class") {
                            unit.types.push(TypeDecl { name: last_segment(&alias).to_owned(), fqn: alias.trim_start_matches('\\').to_owned(), kind: Kind::Alias, line: line(*n), name_line: line(*n), start: n.start_byte(),
                                supers: vec![target.to_owned()], ..TypeDecl::default() });
                        }
                    }
                }
                _ => {}
            }
        }
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if TYPES.contains(&n.kind()) {
                unit.types.extend(self.declaration(n, src, &namespace, n.kind() != "anonymous_class" && !direct.contains(&n.id())));
            }
            stack.extend(named_children(n));
        }
        unit
    }

    fn expr<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Ex<'t> {
        let field = |name: &str| node.child_by_field_name(name);
        let arguments = || Args::count(child_of_kind(node, &["arguments"]).map_or(0, |a| a.named_child_count() as usize));
        match node.kind() {
            "variable_name" => match text(node, src) {
                "$this" => Ex::This,
                name => Ex::Name(name.to_owned()),
            },
            "parenthesized_expression" | "clone_expression" => named_children(node).first().map_or(Ex::Other, |n| Ex::Same(*n)),
            "null" => Ex::Nil,
            "conditional_expression" => match (field("body"), field("alternative")) {
                (Some(a), Some(b)) => Ex::Either(vec![a, b]),
                _ => Ex::Other,
            },
            "binary_expression" if has_token(node, "??") => match (field("left"), field("right")) {
                (Some(a), Some(b)) => Ex::Either(vec![a, b]),
                _ => Ex::Other,
            },
            "array_creation_expression" => {
                let values = named_children(node);
                if values.iter().all(|v| v.kind() == "array_element_initializer" && v.named_child_count() == 1) {
                    Ex::List(ARRAY, values.iter().filter_map(|v| v.named_child(0)).collect())
                } else { Ex::Other }
            }
            "subscript_expression" => node.named_child(0).filter(|_| node.named_child_count() == 2).map_or(Ex::Other, Ex::Index),
            // an enum case; a class constant has no written type
            "class_constant_access_expression" => match (node.named_child(0), node.named_child(1)) {
                (Some(s), Some(n)) if NAMES.contains(&s.kind()) || s.kind() == "relative_scope" => Ex::StaticField(text(s, src).to_owned(), text(n, src).to_owned()),
                _ => Ex::Other,
            },
            "assignment_expression" => field("right").map_or(Ex::Other, Ex::Same),
            "object_creation_expression" => match named_children(node).into_iter().find(|c| NAMES.contains(&c.kind()) || c.kind() == "relative_scope") {
                Some(c) if text(c, src) != "parent" => Ex::New(text(c, src).to_owned(), arguments()),
                _ => Ex::Other,
            },
            "member_access_expression" | "nullsafe_member_access_expression" => match (field("object"), field("name")) {
                (Some(o), Some(n)) if n.kind() == "name" => Ex::Field(o, text(n, src).to_owned()),
                _ => Ex::Other,
            },
            "scoped_property_access_expression" => match (field("scope"), field("name")) {
                (Some(s), Some(n)) if s.kind() != "variable_name" && n.kind() == "variable_name" => Ex::StaticField(text(s, src).to_owned(), property_name(n, src)),
                _ => Ex::Other,
            },
            "member_call_expression" | "nullsafe_member_call_expression" => match (field("object"), field("name")) {
                (Some(o), Some(n)) if n.kind() == "name" => Ex::Call(Call { receiver: Some(Receiver::Node(o)), name: text(n, src).to_owned(), args: arguments() }),
                _ => Ex::Other,
            },
            "scoped_call_expression" => match (field("scope"), field("name")) {
                (Some(s), Some(n)) if n.kind() == "name" => {
                    let receiver = match text(s, src) {
                        "parent" => Receiver::Super,
                        _ if s.kind() == "variable_name" => Receiver::Node(s),
                        name if NAMES.contains(&s.kind()) || s.kind() == "relative_scope" => Receiver::Type(name.to_owned()),
                        _ => return Ex::Other,
                    };
                    Ex::Call(Call { receiver: Some(receiver), name: text(n, src).to_owned(), args: arguments() })
                }
                _ => Ex::Other,
            },
            "function_call_expression" => match field("function").filter(|f| f.kind() == "name") {
                Some(f) => Ex::Call(Call { receiver: None, name: text(f, src).to_owned(), args: arguments() }),
                None => field("function").filter(|f| f.kind() == "variable_name").map_or(Ex::Other, |f| Ex::Apply(f, arguments())),
            },
            _ => Ex::Other,
        }
    }

    fn call_at<'t>(&self, name: Node<'t>, src: &Source<'t>) -> Option<Node<'t>> {
        let mut n = name;
        while let Some(p) = src.parent(n) {
            match p.kind() {
                "object_creation_expression" => return Some(p),
                "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression" => {
                    return (p.child_by_field_name("name")?.id() == n.id()).then_some(p);
                }
                k if NAMES.contains(&k) => n = p,
                _ => return (n.kind() == "object_creation_expression").then_some(n),
            }
        }
        None
    }

    fn binds<'t>(&self, parent: Node<'t>, child: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        let mut out = Vec::new();
        match parent.kind() {
            "arrow_function" => {
                for p in parent.child_by_field_name("parameters").map(named_children).unwrap_or_default() {
                    let Some(n) = p.child_by_field_name("name") else { continue };
                    let how = p.child_by_field_name("type").map_or(How::Opaque, |t| How::Typed(text(t, src).to_owned(), t));
                    out.push(Bind { name: text(n, src).to_owned(), how });
                }
            }
            // the statements before the call, in order: an assignment gives the value, one inside another statement may
            // not run; `assert($x instanceof T)` narrows
            "compound_statement" => {
                for s in named_children(parent).into_iter().filter(|s| s.end_byte() <= child.start_byte()) {
                    let direct = s.named_child(0).filter(|_| s.kind() == "expression_statement");
                    if let Some((l, r)) = direct.filter(|d| d.kind() == "assignment_expression" && !has_token(*d, "&")).and_then(|d| Some((d.child_by_field_name("left")?, d.child_by_field_name("right")?))) {
                        if l.kind() == "variable_name" {
                            out.extend(assigned_in(r, src).into_iter().map(|name| Bind { name, how: How::Opaque }));
                            out.push(Bind { name: text(l, src).to_owned(), how: How::Init(r) });
                            continue;
                        }
                    }
                    let tested = direct.filter(|d| d.kind() == "function_call_expression" && d.child_by_field_name("function").is_some_and(|f| text(f, src) == "assert"))
                        .and_then(|d| child_of_kind(d, &["arguments"])).and_then(|a| a.named_child(0)).and_then(|a| a.named_child(0)).and_then(|t| instance_test(t, src));
                    if let Some((name, ty)) = tested {
                        out.push(Bind { name, how: How::Typed(text(ty, src).to_owned(), ty) });
                        continue;
                    }
                    if direct.is_some_and(|d| d.kind() == "assignment_expression" && d.child_by_field_name("left").is_some_and(|l| matches!(l.kind(), "list_literal" | "array_creation_expression"))) {
                        // `[$a, $b] = …`: read by the bindings of the function
                        let names = assigned_in(s, src);
                        out.retain(|b| !names.contains(&b.name));
                        out.extend(self.scope_of(s, src));
                        continue;
                    }
                    out.extend(assigned_in(s, src).into_iter().map(|name| Bind { name, how: How::Opaque }));
                }
            }
            // what a loop assigns may come from the turn before
            "while_statement" | "do_statement" | "for_statement" | "foreach_statement" => {
                let body = parent.child_by_field_name("body").filter(|b| b.id() == child.id());
                let head = parent.child_by_field_name("condition").into_iter().chain(named_children(parent).into_iter().filter(|c| parent.kind() == "for_statement" && c.kind().ends_with("assignment_expression")));
                out.extend(body.into_iter().chain(head).flat_map(|b| assigned_in(b, src)).map(|name| Bind { name, how: How::Opaque }));
                if parent.kind() == "foreach_statement" && body.is_some() {
                    let parts = named_children(parent);
                    for c in parts.iter().skip(1).filter(|c| c.start_byte() < child.start_byte()) {
                        match c.kind() {
                            "variable_name" if !out.iter().any(|b| b.name == text(*c, src)) => out.push(Bind { name: text(*c, src).to_owned(), how: How::Element(parts[0]) }),
                            _ => out.extend(variables(*c, src).into_iter().map(|name| Bind { name, how: How::Opaque })),
                        }
                    }
                }
            }
            "catch_clause" => out.extend(parent.child_by_field_name("name").map(|n| Bind {
                name: text(n, src).to_owned(),
                how: parent.child_by_field_name("type").filter(|t| t.named_child_count() == 1).map_or(How::Opaque, |t| How::Typed(text(t, src).to_owned(), t)),
            })),
            // `if ($x instanceof T) { … }`
            "if_statement" if parent.child_by_field_name("body").is_some_and(|b| b.id() == child.id()) => {
                let condition = parent.child_by_field_name("condition").and_then(|c| if c.kind() == "parenthesized_expression" { c.named_child(0) } else { Some(c) });
                out.extend(condition.into_iter().flat_map(|c| assigned_in(c, src)).map(|name| Bind { name, how: How::Opaque }));
                if let Some((name, ty)) = condition.and_then(|c| instance_test(c, src)).filter(|(_, ty)| NAMES.contains(&ty.kind())) {
                    // (an assignment in the branch is met first)
                    out.push(Bind { name, how: How::Typed(text(ty, src).to_owned(), ty) });
                }
            }
            // what stands before the call in the same statement (a condition, an argument, the left of `&&`)
            _ => {
                for s in named_children(parent).into_iter().filter(|s| s.end_byte() <= child.start_byte()) {
                    out.extend(assigned_in(s, src).into_iter().map(|name| Bind { name, how: How::Opaque }));
                }
            }
        }
        out
    }

    fn function_binds<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Option<Vec<Bind<'t>>> {
        FUNCTIONS.contains(&node.kind()).then(|| self.scope(node, src))
    }

    /// A closure sees only the variables it captures; one captured by reference may be assigned by both.
    fn hides(&self, node: Node, name: &str, src: &Source) -> bool {
        node.kind() == "anonymous_function" && {
            let captured = named_children(node).into_iter().chain(node.child_by_field_name("parameters").map(named_children).unwrap_or_default())
                .filter(|c| c.kind() == "anonymous_function_use_clause").flat_map(named_children)
                .any(|c| c.kind() == "variable_name" && text(c, src) == name);
            !captured
        }
    }

    fn written(&self, written: &str) -> Option<Written> {
        let t = written.trim();
        let (mut optional, mut names) = (false, Vec::new());
        for part in t.split('|').map(str::trim) {
            if part.eq_ignore_ascii_case("null") { optional = true } else { names.push(part) }
        }
        let [one] = names[..] else { return None };
        let name = match one.strip_prefix('?') {
            Some(inner) => {
                optional = true;
                inner.trim()
            }
            None => one,
        };
        if matches!(name.to_ascii_lowercase().as_str(), "int" | "string" | "bool" | "float" | "callable" | "iterable" | "object" | "mixed" | "void" | "never" | "false" | "true") {
            return None;
        }
        (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '\\'))).then(|| Written { name: name.to_owned(), args: Vec::new(), optional })
    }

    fn lookup(&self, ws: &Workspace, name: &str, at: &At, _object: bool) -> Option<Rc<TypeInfo>> {
        // names already qualified: declarations of the unit itself, `self`
        let fqn = if name.eq_ignore_ascii_case("self") {
            at.outers.first()?.clone()
        } else if at.outers.is_empty() && at.unit.types.iter().any(|t| t.fqn == name) || at.outers.iter().any(|o| o == name) {
            name.to_owned()
        } else if let Some(absolute) = name.strip_prefix('\\') {
            absolute.to_owned()
        } else {
            let namespace = at.unit.packages.first()?;
            let (first, rest) = name.split_once('\\').map_or((name, ""), |(f, r)| (f, r));
            let join = |a: &str, b: &str| if b.is_empty() { a.to_owned() } else if a.is_empty() { b.to_owned() } else { format!("{a}\\{b}") };
            if first.eq_ignore_ascii_case("namespace") {
                join(namespace, rest)
            } else {
                match at.unit.imports.iter().find(|i| i.alias.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(first))) {
                    Some(i) => join(&i.path, rest),
                    None => join(namespace, name),
                }
            }
        };
        let own = at.unit.types.iter().filter(|t| t.fqn == fqn && !t.private).count() == 1;
        if !own && !fqn.contains('\\') {
            // rule 1: another file may declare a global name
            return None;
        }
        if own {
            let i = at.unit.types.iter().position(|t| t.fqn == fqn && !t.private)?;
            return ws.intern(format!("{}#{fqn}", at.unit.path), || {
                let d = &at.unit.types[i];
                Some(TypeInfo { key: fqn.clone(), name: d.name.clone(), kind: d.kind, parts: vec![(at.unit.clone(), i)], extensions: Vec::new() })
            });
        }
        let t = ws.by_fqn(&fqn, false, false)?;
        t.parts.iter().all(|(u, i)| !u.types[*i].private).then_some(t)
    }
}

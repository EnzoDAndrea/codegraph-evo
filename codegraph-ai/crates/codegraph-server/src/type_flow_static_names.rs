// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the names and the expressions of the static evaluator: what a name is bound to where it is used, what a
//! check proves of it, the type of an expression; the decisions for the open sites, the operators and the functions used as
//! values.
use super::calls::*;
use super::*;

/// A name a pattern or a declaration introduces: where it is written and its written type (`var` for none).
pub(super) type Designation<'t> = (Node<'t>, Option<Node<'t>>);

pub(super) fn same(a: Node, b: Node) -> bool {
    a.id() == b.id()
}

pub(super) fn inside(n: Node, outer: Node) -> bool {
    outer.start_byte() <= n.start_byte() && n.end_byte() <= outer.end_byte()
}

/// Unary numeric promotion.
fn promoted(name: &str) -> Option<&str> {
    match numeric(name)? {
        1..=3 => Some("int"),
        _ => Some(name),
    }
}

/// Binary numeric promotion (JLS 5.6.2, C# 12.4.7.3).
fn binary<'n>(f: Family, a: &'n str, b: &'n str) -> Option<&'n str> {
    let (a, b) = (promoted(a)?, promoted(b)?);
    if a == b {
        return Some(a);
    }
    if f == Family::CSharp {
        if a == "decimal" || b == "decimal" {
            let other = if a == "decimal" { b } else { a };
            return (!matches!(other, "float" | "double")).then_some("decimal");
        }
        // `int` with `uint` is computed as `long`; a signed type with `ulong` is an error
        return match (a, b) {
            ("int", "uint") | ("uint", "int") => Some("long"),
            _ if widens(f, a, b) => Some(b),
            _ if widens(f, b, a) => Some(a),
            _ => None,
        };
    }
    Some(if numeric(a) >= numeric(b) { a } else { b })
}

/// A statement after which control does not go on.
pub(super) fn leaves(n: Node) -> bool {
    match n.kind() {
        "return_statement" | "throw_statement" | "break_statement" | "continue_statement" | "yield_statement" | "jump_expression" | "goto_statement" => true,
        "block" | "control_structure_body" | "statements" => named_children(n).into_iter().rfind(|c| !c.is_extra()).is_some_and(leaves),
        "expression_statement" => false,
        _ => false,
    }
}

impl World {
    // --- names ---------------------------------------------------------------------------------------------------

    /// C#: the names bound in an expression or a statement, visible after it (`out var x`, patterns, `var (a, b)`).
    pub(super) fn csharp_designations<'t>(&self, file: &File, n: Node<'t>, out: &mut Vec<Designation<'t>>) {
        match n.kind() {
            k if LAMBDAS.contains(&k) || FUN_KINDS.contains(&k) || TYPE_KINDS.contains(&k) => return,
            "block" | "while_statement" | "for_statement" | "foreach_statement" | "using_statement" | "lock_statement" | "switch_statement" | "fixed_statement" | "do_statement" | "try_statement" => return,
            "if_statement" => {
                if let Some(c) = field(n, "condition") {
                    self.csharp_designations(file, c, out);
                }
                return;
            }
            "switch_expression" => {
                // the patterns of an arm are its own
                if let Some(v) = named_children(n).into_iter().next() {
                    self.csharp_designations(file, v, out);
                }
                return;
            }
            "declaration_expression" | "declaration_pattern" | "recursive_pattern" | "var_pattern" => {
                if let Some(name) = field(n, "name") {
                    out.push((name, field(n, "type")));
                }
            }
            "parenthesized_variable_designation" | "tuple_pattern" => {
                let mut c = n.walk();
                out.extend(n.children_by_field_name("name", &mut c).map(|x| (x, None)));
            }
            _ => {}
        }
        for c in named_children(n) {
            self.csharp_designations(file, c, out);
        }
    }

    /// The type of a C# name introduced with `var`: from the value it takes apart, the argument, the subject.
    pub(super) fn csharp_designated(&self, file: &File, name: Node) -> T {
        let mut n = name;
        let mut path: Vec<usize> = Vec::new();
        while let Some(p) = n.parent() {
            match p.kind() {
                "tuple_pattern" | "parenthesized_variable_designation" => path.push(named_children(p).iter().filter(|c| !c.is_extra()).position(|c| same(*c, n)).unwrap_or(0)),
                "declaration_expression" => {
                    if let Some(a) = p.parent().filter(|a| a.kind() == "argument") {
                        if let Some(t) = a.parent().filter(|t| t.kind() == "tuple_expression") {
                            path.push(named_children(t).iter().position(|c| same(*c, a)).unwrap_or(0));
                            n = t;
                            continue;
                        }
                        let t = self.wanted(file, p);
                        return t.bare();
                    }
                }
                "variable_declarator" | "assignment_expression" => {
                    let value = field(p, "right").or_else(|| last_value(p)).filter(|v| !same(*v, n));
                    return path.iter().rev().fold(value.map_or(T::Unknown, |v| self.ex(file, v)), |t, j| self.component(file, &t, *j));
                }
                "foreach_statement" => {
                    let t = field(p, "right").map_or(T::Unknown, |v| self.element(Family::CSharp, &self.ex(file, v)));
                    return path.iter().rev().fold(t, |t, j| self.component(file, &t, *j));
                }
                "subpattern" => {
                    let member = named_children(p).into_iter().next().filter(|m| m.kind() == "identifier" && !same(*m, n));
                    let whole = {
                        let mut up = p.parent();
                        while up.is_some_and(|u| u.kind() != "recursive_pattern") {
                            up = up.and_then(|u| u.parent());
                        }
                        up
                    };
                    let Some(whole) = whole else { return T::Unknown };
                    let t = field(whole, "type").map_or_else(|| T::Unknown, |t| self.type_node(file, t));
                    return match member {
                        Some(m) => self.member_field(&t, file.t(m)).unwrap_or(T::Unknown),
                        None => {
                            let j = p.parent().map(named_children).unwrap_or_default().iter().position(|c| same(*c, p)).unwrap_or(0);
                            self.component(file, &t, j)
                        }
                    };
                }
                "is_pattern_expression" => {
                    let t = field(p, "expression").map_or(T::Unknown, |v| self.ex(file, v).bare());
                    return path.iter().rev().fold(t, |t, j| self.component(file, &t, *j));
                }
                "switch_expression_arm" | "switch_section" => {
                    let mut up = p.parent();
                    while up.is_some_and(|u| !matches!(u.kind(), "switch_expression" | "switch_statement")) {
                        up = up.and_then(|u| u.parent());
                    }
                    let subject = up.and_then(|u| field(u, "value").or_else(|| named_children(u).into_iter().next()));
                    let t = subject.map_or(T::Unknown, |v| self.ex(file, v).bare());
                    return path.iter().rev().fold(t, |t, j| self.component(file, &t, *j));
                }
                "declaration_pattern" | "var_pattern" | "tuple_expression" => {}
                _ => return T::Unknown,
            }
            n = p;
        }
        T::Unknown
    }

    pub(super) fn designated<'t>(&self, file: &File, list: Vec<Designation<'t>>, name: &str, at: Node<'t>) -> Option<Bind<'t>> {
        let (n, ty) = list.into_iter().rfind(|(n, _)| file.t(*n) == name && n.start_byte() < at.start_byte())?;
        let written = ty.filter(|t| !matches!(file.t(*t), "var") && t.kind() != "implicit_type");
        Some(match written {
            Some(t) => Bind::Ty(self.type_node(file, t)),
            None => {
                let t = match file.f {
                    Family::CSharp => self.guard(5, n.id(), T::Unknown, || self.csharp_designated(file, n)),
                    _ => self.guard(5, n.id(), T::Unknown, || self.java_component(file, n)),
                };
                if t.known() { Bind::Ty(t) } else { Bind::Unknown }
            }
        })
    }

    /// Java: `var n` in a record pattern: the component at its place.
    pub(super) fn java_component(&self, file: &File, name: Node) -> T {
        let Some(part) = name.parent().filter(|p| p.kind() == "record_pattern_component") else { return T::Unknown };
        let Some(body) = part.parent() else { return T::Unknown };
        let j = named_children(body).iter().position(|c| same(*c, part)).unwrap_or(0);
        let Some(ty) = body.parent().and_then(|p| named_children(p).into_iter().next()) else { return T::Unknown };
        self.component(file, &self.type_node(file, ty), j)
    }

    /// Kotlin: what a condition says of `name` when it is `want`: the type it is, or `Null` for «not null».
    pub(super) fn kotlin_fact(&self, file: &File, c: Node, want: bool, name: &str) -> Option<T> {
        match c.kind() {
            "parenthesized_expression" => self.kotlin_fact(file, named_children(c).into_iter().next()?, want, name),
            "prefix_expression" if file.t(c).starts_with('!') => self.kotlin_fact(file, named_children(c).into_iter().last()?, !want, name),
            "conjunction_expression" | "disjunction_expression" => {
                if (c.kind() == "conjunction_expression") != want {
                    return None;
                }
                named_children(c).into_iter().rev().find_map(|k| self.kotlin_fact(file, k, want, name))
            }
            "check_expression" => {
                let kids = named_children(c);
                // the token `!is` leaves no node: the operator is what stands between the operands
                let op = std::str::from_utf8(&file.src.bytes[kids.first()?.end_byte()..kids.last()?.start_byte()]).ok()?.trim();
                if file.t(*kids.first()?).trim_start_matches("this.") != name || !op.ends_with("is") || op.starts_with('!') == want {
                    return None;
                }
                Some(self.type_node(file, *kids.last()?))
            }
            "equality_expression" => {
                let kids: Vec<Node> = all(c).into_iter().filter(|k| !k.is_extra()).collect();
                let [a, op, b] = kids.as_slice() else { return None };
                let (a, op, b) = (file.t(*a), file.t(*op), file.t(*b));
                let null = a == name && b == "null" || b == name && a == "null";
                (null && matches!(op, "!=" | "!==") == want && matches!(op, "!=" | "!==" | "==" | "===")).then_some(T::Null)
            }
            _ => None,
        }
    }

    /// The names a node of the scope chain introduces for `child`.
    pub(super) fn binder<'t>(&self, file: &File, x: Node<'t>, child: Node<'t>, name: &str, at: Node<'t>, facts: &mut Vec<T>) -> Option<Bind<'t>> {
        let f = file.f;
        let typed = |ty: Option<Node<'t>>, value: &dyn Fn() -> T| -> Bind<'t> {
            let t = match ty.filter(|t| t.kind() != "implicit_type" && file.t(*t) != "var") {
                Some(t) => self.type_node(file, t),
                None => self.guard(5, x.id() ^ name.len(), T::Unknown, value),
            };
            if t.known() { Bind::Ty(t) } else { Bind::Unknown }
        };
        if Self::is_lambda(x) {
            let named = self.lambda_params(file, x);
            match named {
                Some(ps) => {
                    for (j, (n, ty, p)) in ps.iter().enumerate() {
                        if n.as_deref() == Some(name) {
                            return Some(typed(*ty, &|| self.expected(file, x).and_then(|(_, ps, _)| ps.get(j).cloned()).unwrap_or(T::Unknown)));
                        }
                        if n.is_none() {
                            if let Some(i) = named_children(*p).iter().filter(|v| v.kind() == "variable_declaration").position(|v| kid(*v, "simple_identifier").is_some_and(|i| file.t(i) == name)) {
                                // `(id: Int)` writes the type of the part
                                let written = named_children(*p).into_iter().filter(|v| v.kind() == "variable_declaration").nth(i).and_then(|v| named_children(v).into_iter().find(|k| KT_TYPES.contains(&k.kind())));
                                return Some(typed(written, &|| self.expected(file, x).and_then(|(_, ps, _)| ps.get(j).cloned()).map_or(T::Unknown, |t| self.component(file, &t, i))));
                            }
                        }
                    }
                }
                None if name == "it" => return Some(typed(None, &|| self.expected(file, x).and_then(|(_, ps, _)| (ps.len() == 1).then(|| ps[0].clone())).unwrap_or(T::Unknown))),
                None => {}
            }
            return None;
        }
        if FUN_KINDS.contains(&x.kind()) || x.kind() == "delegate_declaration" {
            let list = field(x, "parameters").or_else(|| kid(x, "function_value_parameters"));
            if let Some(list) = list {
                if let Some(p) = self.params(file, list).into_iter().find(|p| p.name == name) {
                    return Some(if p.ty.known() { Bind::Ty(p.ty) } else { Bind::Unknown });
                }
            }
            return self.context_parameter(file, x, name);
        }
        if f == Family::Kotlin && matches!(x.kind(), "property_declaration" | "getter" | "setter") {
            if let Some(b) = property_of(x).and_then(|p| self.context_parameter(file, p, name)) {
                return Some(b);
            }
        }
        match f {
            Family::Java => {
                let is = |n: &str| field(x, n).is_some_and(|k| same(k, child));
                match x.kind() {
                    "enhanced_for_statement" if is("body") && field(x, "name").is_some_and(|n| file.t(n) == name) => {
                        return Some(typed(field(x, "type"), &|| field(x, "value").map_or(T::Unknown, |v| self.element(f, &self.ex(file, v)))));
                    }
                    "for_statement" if !is("init") => {
                        if let Some(b) = field(x, "init").and_then(|i| self.declares(file, i, name, at, facts)) {
                            return Some(b);
                        }
                    }
                    "catch_clause" => {
                        let p = kid(x, "catch_formal_parameter")?;
                        if field(p, "name").is_some_and(|n| file.t(n) == name) {
                            let types = kid(p, "catch_type").map(named_children).unwrap_or_default();
                            // `catch (A | B e)`: the nearest class above both
                            let mut all = types.iter().map(|t| self.type_node(file, *t));
                            let first = all.next()?;
                            let chain = |t: &T| match t {
                                T::Cls(i, a) => self.up(*i, a).0.into_iter().filter(|(j, _, _)| self.cls(*j).kind != "interface").map(|(j, _, _)| j).collect(),
                                _ => Vec::new(),
                            };
                            let above = all.fold(first, |a, b| {
                                let other = chain(&b);
                                chain(&a).into_iter().find(|j| other.contains(j)).map_or(T::Unknown, |j| T::Cls(j, Vec::new()))
                            });
                            return Some(if above.known() { Bind::Ty(above) } else { Bind::Unknown });
                        }
                    }
                    "try_with_resources_statement" if is("body") => {
                        for r in field(x, "resources").map(named_children).unwrap_or_default().into_iter().rev() {
                            if let Some(b) = self.declares(file, r, name, at, facts) {
                                return Some(b);
                            }
                        }
                    }
                    _ => {}
                }
                self.designated(file, java_binder(&file.src.bytes, x, child), name, at)
            }
            Family::CSharp => {
                match x.kind() {
                    "foreach_statement" if field(x, "body").is_some_and(|b| same(b, child)) => {
                        let left = field(x, "left")?;
                        if left.kind() == "identifier" {
                            if file.t(left) == name {
                                return Some(typed(field(x, "type"), &|| field(x, "right").map_or(T::Unknown, |v| self.element(f, &self.ex(file, v)))));
                            }
                        } else {
                            let mut list = Vec::new();
                            self.csharp_designations(file, left, &mut list);
                            return self.designated(file, list, name, at);
                        }
                    }
                    "for_statement" => {
                        if let Some(b) = field(x, "initializer").filter(|i| !same(*i, child)).and_then(|i| self.declares(file, i, name, at, facts)) {
                            return Some(b);
                        }
                    }
                    "catch_clause" => {
                        let d = kid(x, "catch_declaration")?;
                        if field(d, "name").is_some_and(|n| file.t(n) == name) {
                            return Some(typed(field(d, "type"), &|| T::Unknown));
                        }
                    }
                    "accessor_declaration" if name == "value" => {
                        let owner = x.parent().and_then(|l| l.parent());
                        return Some(typed(owner.and_then(|o| field(o, "type")), &|| T::Unknown));
                    }
                    _ => {}
                }
                None
            }
            _ => {
                match x.kind() {
                    "for_statement" if child.kind() == "control_structure_body" => {
                        let kids = named_children(x);
                        let v = kids.iter().position(|k| matches!(k.kind(), "variable_declaration" | "multi_variable_declaration"))?;
                        let over = *kids.get(v + 1)?;
                        return self.kotlin_variable(file, kids[v], name, &|| self.element(f, &self.ex(file, over)));
                    }
                    "catch_block" => {
                        if kid(x, "simple_identifier").is_some_and(|n| file.t(n) == name) && child.kind() == "statements" {
                            return Some(typed(named_children(x).into_iter().find(|k| KT_TYPES.contains(&k.kind())), &|| T::Unknown));
                        }
                    }
                    "setter" => {
                        if let Some(p) = kid(x, "parameter_with_optional_type").filter(|p| kid(*p, "simple_identifier").is_some_and(|n| file.t(n) == name)) {
                            let ty = named_children(p).into_iter().find(|k| KT_TYPES.contains(&k.kind()));
                            return Some(typed(ty, &|| T::Unknown));
                        }
                    }
                    "when_entry" if matches!(child.kind(), "control_structure_body" | "when_condition") => {
                        let subject = x.parent().and_then(|w| kid(w, "when_subject"));
                        let mut conditions: Vec<Node> = named_children(x).into_iter().filter(|k| k.kind() == "when_condition").collect();
                        // the guard holds in the branch; the type test before it holds in both
                        if let Some(k) = conditions.iter().position(|c| file.src.guards.contains(&c.start_byte())) {
                            let guard = conditions.remove(k);
                            if child.kind() == "control_structure_body" {
                                facts.extend(named_children(guard).into_iter().next().and_then(|g| self.kotlin_fact(file, g, true, name)));
                            } else if !same(child, guard) {
                                return None;
                            }
                        } else if child.kind() == "when_condition" {
                            return None;
                        }
                        if let [one] = conditions.as_slice() {
                            let test = named_children(*one).into_iter().next();
                            let subject_name = subject.and_then(|s| {
                                let kids = named_children(s);
                                kids.iter().find(|k| k.kind() == "variable_declaration").and_then(|v| kid(*v, "simple_identifier")).or_else(|| kids.first().copied().filter(|k| matches!(k.kind(), "simple_identifier" | "this_expression")))
                            });
                            match (test, subject_name) {
                                (Some(t), Some(s)) if t.kind() == "type_test" && file.t(s) == name && !file.t(t).starts_with('!') => {
                                    facts.push(named_children(t).into_iter().next().map_or(T::Unknown, |t| self.type_node(file, t)));
                                }
                                (Some(t), None) if subject.is_none() => facts.extend(self.kotlin_fact(file, t, true, name)),
                                _ => {}
                            }
                        }
                    }
                    "when_expression" if child.kind() == "when_entry" => {
                        let s = kid(x, "when_subject")?;
                        let kids = named_children(s);
                        let v = kids.iter().position(|k| k.kind() == "variable_declaration")?;
                        let value = kids.get(v + 1).copied();
                        return self.kotlin_variable(file, kids[v], name, &|| value.map_or(T::Unknown, |e| self.ex(file, e)));
                    }
                    "conjunction_expression" | "disjunction_expression" => {
                        let left = named_children(x).into_iter().next()?;
                        if !same(left, child) {
                            facts.extend(self.kotlin_fact(file, left, x.kind() == "conjunction_expression", name));
                        }
                    }
                    "if_expression" if child.kind() == "control_structure_body" => {
                        let kids = all(x);
                        let condition = named_children(x).into_iter().next()?;
                        let at_else = kids.iter().position(|k| k.kind() == "else");
                        let here = kids.iter().position(|k| same(*k, child))?;
                        facts.extend(self.kotlin_fact(file, condition, at_else.is_none_or(|e| here < e), name));
                    }
                    "class_declaration" if matches!(child.kind(), "delegation_specifier" | "class_body") => {
                        // a parameter of the primary constructor is seen by the initializers only
                        let in_member = {
                            let mut n = at;
                            let mut found = false;
                            while !same(n, child) {
                                found |= matches!(n.kind(), "function_declaration" | "secondary_constructor" | "getter" | "setter") || TYPE_KINDS.contains(&n.kind());
                                match n.parent() {
                                    Some(p) => n = p,
                                    None => break,
                                }
                            }
                            found
                        };
                        if !in_member {
                            let p = kid(x, "primary_constructor")?;
                            if let Some(p) = self.params(file, p).into_iter().find(|p| p.name == name) {
                                return Some(if p.ty.known() { Bind::Ty(p.ty) } else { Bind::Unknown });
                            }
                        }
                    }
                    _ => {}
                }
                None
            }
        }
    }

    /// `context(name: T)` before the declaration `d`.
    fn context_parameter<'t>(&self, file: &File, d: Node, name: &str) -> Option<Bind<'t>> {
        let item = file.src.contexts.iter().filter(|c| c.declaration == d.start_byte()).flat_map(|c| &c.items).find(|i| i.name.as_deref() == Some(name) && name != "_")?;
        let t = self.written(file, d, &item.ty);
        Some(if t.known() { Bind::Ty(t) } else { Bind::Unknown })
    }

    /// A Kotlin variable declaration or a destructuring one.
    pub(super) fn kotlin_variable<'t>(&self, file: &File, v: Node<'t>, name: &str, value: &dyn Fn() -> T) -> Option<Bind<'t>> {
        let parts: Vec<Node> = if v.kind() == "multi_variable_declaration" { named_children(v).into_iter().filter(|k| k.kind() == "variable_declaration").collect() } else { vec![v] };
        let j = parts.iter().position(|p| kid(*p, "simple_identifier").is_some_and(|n| file.t(n) == name))?;
        let t = match named_children(parts[j]).into_iter().find(|k| KT_TYPES.contains(&k.kind())) {
            Some(t) => self.type_node(file, t),
            None => {
                let t = settled(&self.guard(5, parts[j].id(), T::Unknown, value));
                if v.kind() == "multi_variable_declaration" { self.component(file, &t, j) } else { t }
            }
        };
        Some(if t.known() { Bind::Ty(t) } else { Bind::Unknown })
    }

    /// What a statement before the use declares.
    pub(super) fn declares<'t>(&self, file: &File, s: Node<'t>, name: &str, at: Node<'t>, facts: &mut Vec<T>) -> Option<Bind<'t>> {
        match file.f {
            Family::Java => {
                match s.kind() {
                    "local_variable_declaration" => {
                        let mut c = s.walk();
                        for d in s.children_by_field_name("declarator", &mut c) {
                            if field(d, "name").is_some_and(|n| file.t(n) == name) {
                                let ty = field(s, "type").filter(|t| file.t(*t) != "var");
                                let t = match ty {
                                    Some(t) => self.type_node(file, t),
                                    None => field(d, "value").map_or(T::Unknown, |v| settled(&self.ex(file, v))),
                                };
                                let t = if field(d, "dimensions").is_some() { self.array(Family::Java, t) } else { t };
                                return Some(if t.known() { Bind::Ty(t) } else { Bind::Unknown });
                            }
                        }
                    }
                    "resource" => {
                        if field(s, "name").is_some_and(|n| file.t(n) == name) {
                            let t = match field(s, "type").filter(|t| file.t(*t) != "var") {
                                Some(t) => self.type_node(file, t),
                                None => field(s, "value").map_or(T::Unknown, |v| self.ex(file, v)),
                            };
                            return Some(if t.known() { Bind::Ty(t) } else { Bind::Unknown });
                        }
                    }
                    _ => {}
                }
                self.designated(file, java_after(&file.src.bytes, s), name, at)
            }
            Family::CSharp => {
                match s.kind() {
                    "local_function_statement" => return field(s, "name").filter(|n| file.t(*n) == name).map(|_| Bind::Local(s)),
                    "from_clause" => {
                        if field(s, "name").is_some_and(|n| file.t(n) == name) {
                            let t = match field(s, "type") {
                                Some(t) => self.type_node(file, t),
                                None => last_value(s).map_or(T::Unknown, |v| self.element(Family::CSharp, &self.ex(file, v))),
                            };
                            return Some(if t.known() { Bind::Ty(t) } else { Bind::Unknown });
                        }
                        return None;
                    }
                    "let_clause" => {
                        if kid(s, "identifier").is_some_and(|n| file.t(n) == name) {
                            let t = last_value(s).map_or(T::Unknown, |v| self.ex(file, v));
                            return Some(if t.known() { Bind::Ty(t) } else { Bind::Unknown });
                        }
                        return None;
                    }
                    "join_clause" | "join_into_clause" | "query_continuation" => return named_children(s).iter().any(|k| k.kind() == "identifier" && file.t(*k) == name).then_some(Bind::Unknown),
                    _ => {}
                }
                let d = match s.kind() {
                    "local_declaration_statement" => kid(s, "variable_declaration"),
                    "variable_declaration" => Some(s),
                    "global_statement" => return named_children(s).into_iter().find_map(|k| self.declares(file, k, name, at, facts)),
                    _ => None,
                };
                if let Some(d) = d {
                    for v in named_children(d).into_iter().filter(|v| v.kind() == "variable_declarator") {
                        if field(v, "name").is_some_and(|n| file.t(n) == name) {
                            let ty = field(d, "type").filter(|t| t.kind() != "implicit_type" && !file.t(*t).ends_with(" var"));
                            let t = match ty {
                                Some(t) => self.type_node(file, t),
                                None => last_value(v).filter(|x| x.id() != field(v, "name").map_or(0, |n| n.id())).map_or(T::Unknown, |x| self.ex(file, x)),
                            };
                            return Some(if t.known() { Bind::Ty(t) } else { Bind::Unknown });
                        }
                    }
                }
                if s.kind().starts_with("preproc_") {
                    return self.declared_in_branches(file, s, name, at, facts);
                }
                let mut list = Vec::new();
                self.csharp_designations(file, s, &mut list);
                self.designated(file, list, name, at)
            }
            _ => {
                match s.kind() {
                    "property_declaration" => {
                        let kids = named_children(s);
                        let v = kids.iter().position(|k| matches!(k.kind(), "variable_declaration" | "multi_variable_declaration"))?;
                        let value = kids[v + 1..].iter().copied().find(|k| !matches!(k.kind(), "getter" | "setter"));
                        let delegate = value.is_some_and(|k| k.kind() == "property_delegate");
                        return self.kotlin_variable(file, kids[v], name, &|| match value {
                            Some(d) if delegate => match named_children(d).into_iter().next().map(|e| self.ex(file, e)) {
                                Some(T::Cls(i, a)) if self.ty(i).name == "Lazy" && a.len() == 1 => read(a[0].clone()),
                                _ => T::Unknown,
                            },
                            Some(e) => self.ex(file, e),
                            None => T::Unknown,
                        });
                    }
                    k if TYPE_KINDS.contains(&k) => {
                        if kid(s, "type_identifier").is_some_and(|n| file.t(n) == name) {
                            return Some(Bind::Type(s));
                        }
                    }
                    "function_declaration" => {
                        // an extension function is not called by its name alone
                        if kid(s, "simple_identifier").is_some_and(|n| file.t(n) == name) {
                            return Some(Bind::Local(s));
                        }
                    }
                    "if_expression" => {
                        let kids = named_children(s);
                        if !all(s).iter().any(|k| k.kind() == "else") && kids.last().is_some_and(|b| b.kind() == "control_structure_body" && leaves(*b)) {
                            if let Some(fact) = kids.first().and_then(|c| self.kotlin_fact(file, *c, false, name)) {
                                facts.push(fact);
                            }
                        }
                    }
                    "call_expression" => {
                        let kids = named_children(s);
                        if kids.first().is_some_and(|c| matches!(file.t(*c), "require" | "check" | "requireNotNull" | "checkNotNull")) {
                            let arg = kids.get(1).and_then(|c| kid(*c, "value_arguments")).and_then(|l| named_children(l).into_iter().next()).and_then(last_value);
                            if let Some(a) = arg {
                                if file.t(kids[0]).ends_with("NotNull") {
                                    if file.t(a) == name {
                                        facts.push(T::Null);
                                    }
                                } else {
                                    facts.extend(self.kotlin_fact(file, a, true, name));
                                }
                            }
                        }
                    }
                    "assignment" => {
                        // a value given again: what a check said of the old one no longer holds
                        if named_children(s).first().is_some_and(|l| file.t(*l) == name) {
                            facts.push(T::Unknown);
                        }
                    }
                    _ => {}
                }
                None
            }
        }
    }

    /// what an `#if` group before the use declares: a name two branches give two types has none.
    fn declared_in_branches<'t>(&self, file: &File, group: Node<'t>, name: &str, at: Node<'t>, facts: &mut Vec<T>) -> Option<Bind<'t>> {
        let mut found: Option<Bind> = None;
        let mut stack = named_children(group);
        while let Some(s) = stack.pop() {
            let nested = s.kind().starts_with("preproc_");
            if nested {
                stack.extend(named_children(s));
                continue;
            }
            let Some(b) = self.declares(file, s, name, at, facts) else { continue };
            found = Some(match (found, b) {
                (None, b) => b,
                (Some(Bind::Ty(a)), Bind::Ty(b)) if a == b => Bind::Ty(a),
                _ => Bind::Unknown,
            });
        }
        found
    }

    /// What `name` is bound to at `at`, up to the class around it. A construct that introduces the name ends the search
    /// even when its type is unknown.
    pub(super) fn bind<'t>(&self, file: &File, name: &str, at: Node<'t>) -> Bind<'t> {
        let mut facts = Vec::new();
        let b = self.bind_facts(file, name, at, &mut facts);
        self.narrowed(file, b, &facts)
    }

    pub(super) fn narrowed<'t>(&self, file: &File, b: Bind<'t>, facts: &[T]) -> Bind<'t> {
        if let Bind::Ty(t) = &b {
            if let Some(t) = self.narrow(file, t.clone(), facts) {
                return Bind::Ty(t);
            }
        }
        if let (Bind::Unknown, Some(t)) = (&b, facts.iter().take_while(|t| **t != T::Unknown).find(|t| matches!(t, T::Cls(..) | T::Ext(..)))) {
            return Bind::Ty(t.clone());
        }
        b
    }

    /// A type after the checks met between the use and the declaration, nearest first.
    pub(super) fn narrow(&self, file: &File, declared: T, facts: &[T]) -> Option<T> {
        let mut out = declared;
        let mut changed = false;
        for fact in facts.iter().take_while(|t| **t != T::Unknown) {
            match fact {
                T::Null => {
                    changed |= matches!(out, T::Opt(_));
                    out = out.bare();
                }
                T::Cls(..) => {
                    let bare = out.clone().bare();
                    // a check to a supertype says nothing new
                    if bare != *fact && self.fit(file.f, &bare, fact, true) != Fit::Yes {
                        return Some(fact.clone());
                    }
                    out = bare;
                    changed = true;
                }
                _ => {
                    out = out.bare();
                    changed = true;
                }
            }
        }
        changed.then_some(out)
    }

    pub(super) fn bind_facts<'t>(&self, file: &File, name: &str, at: Node<'t>, facts: &mut Vec<T>) -> Bind<'t> {
        let mut child = at;
        while let Some(x) = child.parent() {
            if let Some(b) = self.binder(file, x, child, name, at, facts) {
                return b;
            }
            if TYPE_KINDS.contains(&x.kind()) || anonymous_class(x) && child.kind() == "class_body" {
                return Bind::Class(x);
            }
            let ordered = match file.f {
                Family::Kotlin => matches!(x.kind(), "statements" | "control_structure_body" | "source_file"),
                Family::Java => matches!(x.kind(), "block" | "constructor_body" | "switch_block_statement_group" | "resource_specification"),
                // expression variables of what is written before, in the same statement or block; the branches of an `#if` do not
                // see one another
                _ => !matches!(x.kind(), "declaration_list" | "switch_body" | "switch_expression" | "parameter_list" | "tuple_expression") && !FUN_KINDS.contains(&x.kind())
                    && !matches!(child.kind(), "preproc_else" | "preproc_elif"),
            };
            if ordered && !(file.f == Family::Kotlin && x.kind() == "source_file") {
                let siblings = named_children(x);
                let here = siblings.iter().position(|s| same(*s, child)).unwrap_or(siblings.iter().filter(|s| s.end_byte() <= child.start_byte()).count());
                for s in siblings[..here].iter().rev() {
                    if let Some(b) = self.declares(file, *s, name, at, facts) {
                        return b;
                    }
                }
                // C# local functions are visible in the whole block
                if file.f == Family::CSharp && (matches!(x.kind(), "block" | "compilation_unit") || x.kind().starts_with("preproc_")) {
                    if let Some(s) = siblings.iter().skip(here).filter(|s| !matches!(s.kind(), "preproc_else" | "preproc_elif")).find_map(|s| local_function_in(file, *s, name)) {
                        return Bind::Local(s);
                    }
                }
            }
            child = x;
        }
        Bind::Top
    }

    /// The type of a name used as a value.
    pub(super) fn name(&self, file: &File, name: &str, at: Node) -> T {
        let mut from = at;
        let mut classes = Vec::new();
        let mut facts = Vec::new();
        loop {
            let b = self.bind_facts(file, name, from, &mut facts);
            match self.narrowed(file, b, &facts) {
                Bind::Ty(t) => {
                    // Kotlin: a member of an object literal inside the scope of the local competes with it
                    if file.f == Family::Kotlin && classes.iter().any(|x| self.type_of_decl(file, *x).is_some_and(|i| self.member_field(&self.this_of(i), name).is_some())) {
                        return T::Unknown;
                    }
                    return t;
                }
                Bind::Unknown => return T::Unknown,
                Bind::Local(_) => return T::Unknown,
                Bind::Type(d) => return match self.type_of_decl(file, d) {
                    Some(i) if self.cls(i).kind == "object" => T::Cls(i, Vec::new()),
                    Some(i) => T::Static(i),
                    None => T::Unknown,
                },
                Bind::Class(x) => {
                    if file.f != Family::Kotlin {
                        let Some(i) = self.type_of_decl(file, x) else { return T::Unknown };
                        let t = self.this_of(i);
                        if let Some(ty) = self.member_field(&t, name) {
                            return ty;
                        }
                        // a field nobody sees here
                        let foreign = self.unseen(i, name);
                        if foreign && !name.chars().next().is_some_and(char::is_uppercase) {
                            return T::Unknown;
                        }
                        // a method group, a nested type
                        if file.f == Family::CSharp && !self.members(&t, name).is_empty() {
                            return T::Unknown;
                        }
                    } else {
                        classes.push(x);
                    }
                    from = x;
                }
                Bind::Top => break,
            }
        }
        let single = [name.to_owned()];
        match file.f {
            Family::Kotlin => {
                for level in self.receivers(file, at) {
                    let t = match level {
                        Level::Is(t) => t.bare(),
                        Level::Unknown if name.chars().next().is_some_and(char::is_uppercase) => continue,
                        Level::Unknown => return T::Unknown,
                    };
                    // what a type declared nowhere here may hold: only the platform's members are known
                    let hidden = match &t {
                        T::Cls(..) => false,
                        T::Ext(of, _) => self.platform(Family::Kotlin, of, name),
                        _ => true,
                    };
                    if let Some(ty) = self.member_field(&t, name).or_else(|| hidden.then_some(T::Unknown)) {
                        return self.narrow(file, ty.clone(), &facts).unwrap_or(ty);
                    }
                    if let T::Cls(i, _) = t {
                        let foreign = self.unseen(i, name);
                        if foreign && name.chars().next().is_some_and(char::is_lowercase) {
                            return T::Unknown;
                        }
                    }
                }
                if let Some(ty) = self.imported_member(file, name) {
                    return ty;
                }
                if let (Some(&kf), Some(kt)) = (self.kt_file.get(&file.path), &self.kt) {
                    let levels = kt.borrow().visible(kf, name);
                    for level in levels {
                        let mut found: Vec<T> = level.decls.iter().filter_map(|d| self.top_property(*d)).collect();
                        match found.len() {
                            0 => {}
                            1 => return self.narrow(file, found[0].clone(), &facts).unwrap_or(found.remove(0)),
                            _ => return T::Unknown,
                        }
                        if level.decls.iter().any(|d| self.kt_type.contains_key(d)) {
                            break;
                        }
                    }
                }
                match self.named(file, at, &single, Vec::new()) {
                    T::Cls(i, _) if matches!(self.cls(i).kind, "object" | "companion") => T::Cls(i, Vec::new()),
                    T::Cls(i, _) => T::Static(i),
                    _ => T::Unknown,
                }
            }
            Family::CSharp => {
                let within = self.class_around(file, at).and_then(|i| self.node_for(i, &file.path));
                let imported: Vec<T> = self.cs.as_ref().and_then(|c| c.static_imports(&file.path, within)).unwrap_or_default().iter()
                    .filter_map(|ids| ids.iter().find_map(|id| self.node_type.get(id)).and_then(|&i| self.member_field(&self.this_of(i), name))).collect();
                if let [one] = imported.as_slice() {
                    return one.clone();
                }
                match self.named(file, at, &single, Vec::new()) {
                    T::Cls(i, _) => T::Static(i),
                    _ => T::Unknown,
                }
            }
            _ => match self.java_type(file, at, &single) {
                T::Cls(i, _) => T::Static(i),
                _ => T::Unknown,
            },
        }
    }

    /// Kotlin: `import p.E.CONSTANT`, `import p.Obj.property`.
    pub(super) fn imported_member(&self, file: &File, name: &str) -> Option<T> {
        let kf = *self.kt_file.get(&file.path)?;
        let (owner, member) = self.kt.as_ref()?.borrow().imported_from(kf, name)?;
        let &i = self.kt_type.get(&owner)?;
        let c = self.cls(i);
        if c.fields.get(&member).is_some_and(|l| l.iter().any(|x| x.constant)) {
            return Some(T::Cls(i, Vec::new()));
        }
        matches!(c.kind, "object" | "companion").then(|| self.member_field(&self.this_of(i), &member)).flatten()
    }

    // --- expressions ---------------------------------------------------------------------------------------------

    pub(super) fn ex(&self, file: &File, n: Node) -> T {
        if let Some(t) = file.type_known(n) {
            return t;
        }
        let before = self.cut.get();
        self.cut.set(false);
        let t = self.guard(0, file.busy_key(n), T::Unknown, || self.ex_inner(file, n));
        if !self.cut.get() {
            file.keep_type(n, t.clone());
        }
        self.cut.set(before || self.cut.get());
        t
    }

    pub(super) fn std(&self, f: Family, name: &str) -> T {
        self.lib_type(f, name, Vec::new())
    }

    /// The dotted text of a chain of plain identifiers.
    pub(super) fn dotted(&self, file: &File, n: Node) -> Option<Vec<String>> {
        match n.kind() {
            "identifier" | "simple_identifier" => Some(vec![file.t(n).to_owned()]),
            "alias_qualified_name" => Some(vec![file.t(field(n, "name").or_else(|| named_children(n).into_iter().last())?).to_owned()]),
            "field_access" | "member_access_expression" | "qualified_name" => {
                let mut v = self.dotted(file, field(n, "object").or_else(|| field(n, "expression")).or_else(|| field(n, "qualifier"))?)?;
                v.push(file.t(field(n, "field").or_else(|| field(n, "name")).filter(|x| is_ident(*x))?).to_owned());
                Some(v)
            }
            "navigation_expression" => {
                let kids = named_children(n);
                let mut v = self.dotted(file, *kids.first()?)?;
                v.push(file.t(kid(*kids.get(1)?, "simple_identifier")?).to_owned());
                Some(v)
            }
            _ => None,
        }
    }

    pub(super) fn access(&self, file: &File, n: Node, object: Node, name: &str, safe: bool) -> T {
        let f = file.f;
        let r = self.ex(file, object);
        let made = |i: usize| -> T {
            if f == Family::Kotlin && matches!(self.cls(i).kind, "object" | "companion") { T::Cls(i, Vec::new()) } else { T::Static(i) }
        };
        if let T::Static(i) = r {
            if f == Family::Kotlin {
                let c = self.cls(i);
                if let Some(list) = c.fields.get(name) {
                    if list.iter().any(|x| x.constant) {
                        return T::Cls(i, Vec::new());
                    }
                }
                if let Some(ty) = c.companion.and_then(|j| self.field(file, n, &self.this_of(j), name)) {
                    return ty;
                }
            } else if let Some(ty) = self.member_field(&self.owner(file, object, i), name) {
                return ty;
            }
            return self.nested(i, name).map_or(T::Unknown, made);
        }
        if f == Family::CSharp && matches!(r, T::Opt(_)) {
            match name {
                "Value" => return r.bare(),
                "HasValue" => return T::ext("bool"),
                _ => {}
            }
        }
        if r.known() {
            let t = r.bare();
            // `Object.Nested`
            if let (Family::Kotlin, T::Cls(i, _)) = (f, &t) {
                if matches!(self.cls(*i).kind, "object" | "companion") && !self.ty(*i).name.is_empty() && self.member_field(&t, name).is_none() {
                    if let Some(j) = self.nested(*i, name) {
                        return made(j);
                    }
                }
            }
            let found = self.field(file, n, &t, name).unwrap_or(T::Unknown);
            return if safe && f == Family::Kotlin && found.known() && !matches!(found, T::Opt(_)) { T::Opt(Box::new(found)) } else { found };
        }
        // `a.b.C`: a qualified type name, when its head is no value
        let Some(path) = self.dotted(file, n) else { return T::Unknown };
        let mut head = object;
        while let Some(inner) = field(head, "object").or_else(|| field(head, "expression")).or_else(|| (head.kind() == "navigation_expression").then(|| named_children(head).into_iter().next()).flatten()) {
            head = inner;
        }
        if head.kind() != "alias_qualified_name" {
            let mut from = head;
            loop {
                match self.bind(file, &path[0], from) {
                    Bind::Class(x) => {
                        if self.type_of_decl(file, x).is_none_or(|i| self.member_field(&self.this_of(i), &path[0]).is_some()) {
                            return T::Unknown;
                        }
                        from = x;
                    }
                    Bind::Top => break,
                    _ => return T::Unknown,
                }
            }
        }
        if f == Family::Kotlin {
            let Some(kt) = &self.kt else { return T::Unknown };
            let pkg = path[..path.len() - 1].join(".");
            let found = kt.borrow().package_members(&pkg, name);
            if let [d] = found.as_slice() {
                if let Some(t) = self.top_property(*d) {
                    return t;
                }
            }
        }
        match self.named(file, n, &path, Vec::new()) {
            T::Cls(i, _) => made(i),
            _ => T::Unknown,
        }
    }

    pub(super) fn operator(&self, file: &File, n: Node, op: &str, a: &T, b: Option<&T>) -> Option<(Cand, T)> {
        // C#: the operator of either operand's class that takes them
        let mut found: Vec<Cand> = Vec::new();
        for t in std::iter::once(a).chain(b) {
            let T::Cls(i, args) = t.clone().bare() else { continue };
            for (j, x, _) in self.up(i, &args).0 {
                for (path, start) in &self.cls(j).operators {
                    let Some(&m) = self.fun_at.get(&(path.clone(), *start)) else { continue };
                    let Some(home) = self.file(path) else { continue };
                    let Some(d) = decl_at(home.root(), *start, &["operator_declaration"]) else { continue };
                    if field(d, "operator").map(|o| home.t(o)) != Some(op) {
                        continue;
                    }
                    let Some(sig) = self.sig(m) else { continue };
                    let given: Vec<&T> = std::iter::once(a).chain(b).collect();
                    let sub = self.sub_of(j, &x);
                    if sig.params.len() == given.len() && sig.params.iter().zip(&given).all(|(p, g)| self.fit(file.f, g, &subst(&p.ty, &sub), true) == Fit::Yes) && !found.iter().any(|c: &Cand| matches!(c.what, What::Fun(k) if k == m)) {
                        found.push(Cand { what: What::Fun(m), sig, sub, depth: 0 });
                    }
                }
            }
        }
        let _ = n;
        let [one] = found.as_slice() else { return None };
        Some((one.clone(), subst(&one.sig.ret, &one.sub)))
    }

    /// Kotlin: the function an operator stands for (`plus`, `get`, …): a member, else an extension.
    pub(super) fn convention(&self, file: &File, n: Node, t: &T, name: &str, args: Vec<Arg>) -> Option<Hit> {
        if !t.known() || matches!(t, T::Static(_)) {
            return None;
        }
        let t = t.clone().bare();
        let c = Call { recv: R::None, name: name.to_owned(), args, targs: Vec::new() };
        self.choose(file, n, self.members(&t, name), &c.args, &[], None).or_else(|| self.extension(file, n, &t, &c, &[], false)).map(|x| x.0)
    }

    pub(super) fn convention_result(&self, file: &File, h: &Hit) -> T {
        match h {
            Hit::One(c) => match (&c.what, c.sig.infer) {
                (What::Fun(f), Some(r)) => subst(&subst(&self.value_at(&self.funs[*f].path, r), &c.sub), &calls::left_open(&c.sig.keys, &c.sub)),
                _ => subst(&subst(&c.sig.ret, &c.sub), &calls::left_open(&c.sig.keys, &c.sub)),
            },
            Hit::Val(t) | Hit::Made(_, t) => t.clone(),
            Hit::Many(cs) => {
                let mut all = cs.iter().map(|c| self.convention_result(file, &Hit::One(c.clone())));
                let first = all.next().unwrap_or(T::Unknown);
                if all.all(|t| t == first) { first } else { T::Unknown }
            }
            Hit::No => T::Unknown,
        }
    }

    pub(super) fn ex_inner(&self, file: &File, n: Node) -> T {
        let f = file.f;
        let kind = n.kind();
        let kids = || named_children(n).into_iter().filter(|k| !k.is_extra()).collect::<Vec<_>>();
        if call_kinds(f).contains(&kind) && !matches!(kind, "enum_entry" | "constructor_delegation_call" | "constructor_initializer" | "constructor_invocation") {
            let h = self.hit(file, n);
            let t = self.result(file, n, &h);
            if !t.known() && kind == "object_creation_expression" {
                return field(n, "type").map_or(T::Unknown, |t| self.type_node(file, t));
            }
            if f == Family::CSharp && t.known() {
                if let Some(Call { recv: R::Expr(_, true), .. }) = self.call(file, n) {
                    return self.lifted(t);
                }
            }
            // Kotlin `a?.f()` may be null
            if f == Family::Kotlin && t.known() {
                if let Some(Call { recv: R::Expr(_, true), .. }) = self.call(file, n) {
                    return if matches!(t, T::Opt(_)) { t } else { T::Opt(Box::new(t)) };
                }
            }
            return t;
        }
        match kind {
            "identifier" | "simple_identifier" => {
                if file.t(n) == "null" {
                    return T::Null;
                }
                self.name(file, file.t(n), n)
            }
            "null_literal" | "null" => T::Null,
            "true" | "false" | "boolean_literal" => if f == Family::Kotlin { self.std(f, "Boolean") } else { T::ext(if f == Family::Java { "boolean" } else { "bool" }) },
            "string_literal" | "text_block" | "raw_string_literal" | "verbatim_string_literal" | "interpolated_string_expression" => self.std(f, "String"),
            "character_literal" => if f == Family::Kotlin { self.std(f, "Char") } else { T::ext("char") },
            "integer_literal" | "decimal_integer_literal" | "hex_integer_literal" | "octal_integer_literal" | "binary_integer_literal" | "hex_literal" | "bin_literal" => {
                let t = file.t(n);
                let digits = t.trim_end_matches(['l', 'L', 'u', 'U']);
                let suffix = t[digits.len()..].to_ascii_lowercase();
                let long = suffix.contains('l');
                match f {
                    Family::Kotlin => self.std(f, if long || integer(f, t).is_some_and(|v| v > i32::MAX.into()) { "Long" } else { "Int" }),
                    // C# 6.4.5.3: the first type that holds the value
                    Family::CSharp => {
                        let v = integer(f, t).unwrap_or(0);
                        let types: &[&str] = match (suffix.contains('u'), long) {
                            (false, false) => &["int", "uint", "long", "ulong"],
                            (true, false) => &["uint", "ulong"],
                            (false, true) => &["long", "ulong"],
                            (true, true) => &["ulong"],
                        };
                        T::ext(types.iter().copied().find(|t| range_of(t).is_some_and(|(_, high)| v <= high)).unwrap_or("ulong"))
                    }
                    _ => T::ext(if long { "long" } else { "int" }),
                }
            }
            "unsigned_literal" => self.std(f, if file.t(n).ends_with(['l', 'L']) || integer(f, file.t(n)).is_some_and(|v| v > u32::MAX.into()) { "ULong" } else { "UInt" }),
            "long_literal" => self.std(f, "Long"),
            "real_literal" | "decimal_floating_point_literal" => {
                let t = file.t(n);
                let float = t.ends_with(['f', 'F']);
                match f {
                    Family::Kotlin => self.std(f, if float { "Float" } else { "Double" }),
                    Family::CSharp if t.ends_with(['m', 'M']) => T::ext("decimal"),
                    _ => T::ext(if float { "float" } else { "double" }),
                }
            }
            "this" | "this_expression" => {
                if f == Family::Kotlin {
                    let label = file.t(n).split_once('@').map(|(_, l)| l.trim().to_owned());
                    if let Some(l) = label {
                        let mut x = n.parent();
                        while let Some(p) = x {
                            if TYPE_KINDS.contains(&p.kind()) {
                                if let Some(i) = self.type_of_decl(file, p).filter(|i| self.ty(*i).name == l) {
                                    return self.this_of(i);
                                }
                            }
                            if p.kind() == "function_declaration" && kid(p, "simple_identifier").is_some_and(|m| file.t(m) == l) {
                                return self.sig_of(file, p).recv.unwrap_or(T::Unknown);
                            }
                            x = p.parent();
                        }
                        return T::Unknown;
                    }
                    return match self.receivers(file, n).into_iter().next() {
                        Some(Level::Is(t)) => t,
                        _ => T::Unknown,
                    };
                }
                self.this_class(file, n).map_or(T::Unknown, |i| self.this_of(i))
            }
            "parenthesized_expression" | "checked_expression" | "ref_expression" | "expression_element" | "collection_element" | "with_expression" => kids().first().map_or(T::Unknown, |k| self.ex(file, *k)),
            "control_structure_body" | "statements" => match last_value(n) {
                Some(k) if k.kind() == "}" => kids().last().map_or(T::Unknown, |k| self.ex(file, *k)),
                Some(k) => self.ex(file, k),
                None => T::Unknown,
            },
            "prefix_expression" if kid(n, "label").is_some() => kids().last().map_or(T::Unknown, |k| self.ex(file, *k)),
            "postfix_unary_expression" | "postfix_expression" => {
                let inner = kids().first().map_or(T::Unknown, |k| self.ex(file, *k));
                if file.t(n).trim_end().ends_with('!') { inner.bare() } else { inner }
            }
            "cast_expression" => field(n, "type").map_or(T::Unknown, |t| self.type_node(file, t)),
            "as_expression" => {
                let t = kids().last().map_or(T::Unknown, |t| self.type_node(file, *t));
                let safe = f == Family::Kotlin && all(n).iter().any(|k| file.t(*k) == "as?");
                if safe && t.known() && !matches!(t, T::Opt(_)) { T::Opt(Box::new(t)) } else { t }
            }
            "conditional_expression" | "ternary_expression" => {
                let (Some(a), Some(b)) = (field(n, "consequence"), field(n, "alternative")) else { return T::Unknown };
                self.either(file, vec![a, b])
            }
            "throw_expression" | "jump_expression" | "throw_statement" => T::ext(NOTHING),
            "elvis_expression" => {
                let parts: Vec<Node> = all(n).into_iter().filter(|k| !k.is_extra() && k.kind() != "?:").collect();
                let [a, b] = parts.as_slice() else { return T::Unknown };
                let (l, r) = (self.ex(file, *a), self.ex(file, *b));
                if !l.known() {
                    return T::Unknown;
                }
                let nullable = matches!(r, T::Opt(_) | T::Null);
                let t = self.join(file, vec![l.bare(), r.bare()]);
                if nullable && t.known() && !matches!(t, T::Opt(_)) { T::Opt(Box::new(t)) } else { t }
            }
            "if_expression" => {
                let kids = all(n);
                if !kids.iter().any(|k| k.kind() == "else") {
                    return T::Unknown;
                }
                let bodies: Vec<T> = kids.iter().filter(|k| k.kind() == "control_structure_body").map(|b| self.ex(file, *b)).collect();
                if bodies.len() == 2 { self.join(file, bodies) } else { T::Unknown }
            }
            "when_expression" => {
                let bodies: Vec<T> = kids().iter().filter(|k| k.kind() == "when_entry").filter_map(|e| kid(*e, "control_structure_body")).map(|b| self.ex(file, b)).collect();
                if bodies.is_empty() { T::Unknown } else { self.join(file, bodies) }
            }
            "try_expression" => {
                let mut parts = vec![kid(n, "statements").map_or(T::Unknown, |s| self.ex(file, s))];
                parts.extend(kids().iter().filter(|k| k.kind() == "catch_block").map(|c| kid(*c, "statements").map_or(T::Unknown, |s| self.ex(file, s))));
                self.join(file, parts)
            }
            "switch_expression" => {
                let mut parts = Vec::new();
                if f == Family::CSharp {
                    let arms: Vec<Node> = kids().iter().filter(|k| k.kind() == "switch_expression_arm").filter_map(|a| last_value(*a)).collect();
                    if arms.len() == 2 {
                        return self.either(file, arms);
                    }
                    parts.extend(arms.into_iter().map(|e| self.ex(file, e)));
                } else {
                    for r in field(n, "body").map(named_children).unwrap_or_default() {
                        let Some(e) = named_children(r).into_iter().last() else { return T::Unknown };
                        parts.push(match e.kind() {
                            "expression_statement" => named_children(e).into_iter().next().map_or(T::Unknown, |x| self.ex(file, x)),
                            "throw_statement" => T::ext(NOTHING),
                            _ => T::Unknown,
                        });
                    }
                }
                if parts.is_empty() { T::Unknown } else { self.join(file, parts) }
            }
            "await_expression" => {
                let t = kids().first().map_or(T::Unknown, |k| self.ex(file, *k)).bare();
                match &t {
                    T::Cls(i, a) if self.ty(*i).lib && matches!(self.ty(*i).name.as_str(), "Task" | "ValueTask" | "AsyncUnaryCall") => a.first().cloned().map_or(T::ext("void"), read),
                    _ => T::Unknown,
                }
            }
            // the type of an assignment is the one of the variable
            "assignment_expression" | "assignment" => field(n, "left").map_or(T::Unknown, |l| self.ex(file, l)),
            "instanceof_expression" | "is_expression" | "is_pattern_expression" => T::ext(if f == Family::Java { "boolean" } else { "bool" }),
            // `Array<String>::class.java` reads as a comparison
            "comparison_expression" if file.t(n).contains(">::class") => {
                let (written, rest) = file.t(n).split_once("::class").unwrap_or_default();
                let of = self.written(file, n, written);
                self.lib_type(f, if rest.trim() == ".java" { "Class" } else { "KClass" }, vec![of])
            }
            "check_expression" | "equality_expression" | "comparison_expression" | "conjunction_expression" | "disjunction_expression" => self.std(f, "Boolean"),
            "typeof_expression" => self.std(f, "Type"),
            "default_expression" => field(n, "type").map_or(T::Unknown, |t| self.type_node(file, t)),
            "class_literal" => {
                let of = kids().first().map_or(T::Unknown, |t| self.type_node(file, *t));
                let of = match &of {
                    T::Ext(n, _) if n == "void" => T::Unknown,
                    T::Ext(n, _) => boxed(n).map_or(of.clone(), |b| self.std(f, b)),
                    _ => of,
                };
                self.lib_type(f, "Class", vec![of])
            }
            "tuple_expression" => {
                let args = self.arguments(file, n);
                T::Tup(args.iter().map(|a| a.node.map_or(T::Unknown, |x| self.ex(file, x))).collect(), args.iter().map(|a| a.name.clone().unwrap_or_default()).collect())
            }
            "anonymous_object_creation_expression" => T::Ext(format!("#anonymous{}", n.start_byte()), Vec::new()),
            "array_creation_expression" if f == Family::CSharp => {
                // the ranks hold expressions: `new T[n]`
                let Some(t) = field(n, "type") else { return T::Unknown };
                let of = field(t, "type").map_or(T::Unknown, |e| self.type_node(file, e));
                let rank = field(t, "rank").map_or(1, |r| all(r).iter().filter(|k| k.kind() == ",").count() + 1);
                if !of.known() { T::Unknown } else if rank == 1 { self.array(f, of) } else { T::Ext(format!("[{rank}]"), vec![of]) }
            }
            "array_creation_expression" => {
                // `new T[n][]`: one array for each pair of brackets
                let t = field(n, "type").map_or(T::Unknown, |t| self.type_node(file, t));
                let ranks: usize = kids().iter().filter(|k| k.kind().starts_with("dimensions")).map(|k| if k.kind() == "dimensions" { file.t(*k).matches('[').count() } else { 1 }).sum();
                (0..ranks.max(1)).fold(t, |t, _| self.array(f, t))
            }
            "implicit_array_creation_expression" => {
                let list = kid(n, "initializer_expression").map(named_children).unwrap_or_default();
                // `new[,] { … }`
                let rank = all(n).iter().filter(|k| k.kind() == ",").count() + 1;
                if rank > 1 {
                    return T::Ext(format!("[{rank}]"), vec![T::Unknown]);
                }
                let e = self.join(file, list.iter().map(|x| self.ex(file, *x)).collect());
                self.array(f, e)
            }
            "array_access" => field(n, "array").map_or(T::Unknown, |a| self.element(f, &self.ex(file, a))),
            "element_access_expression" => {
                let Some(e) = field(n, "expression") else { return T::Unknown };
                self.csharp_element(file, n, &self.ex(file, e).bare())
            }
            "conditional_access_expression" => {
                let Some(c) = field(n, "condition") else { return T::Unknown };
                let t = match kid(n, "member_binding_expression") {
                    Some(b) => field(b, "name").map_or(T::Unknown, |m| self.access(file, n, c, file.t(m), true)),
                    None => self.csharp_element(file, n, &self.ex(file, c).bare()),
                };
                self.lifted(t)
            }
            "indexing_expression" => {
                let parts = kids();
                let (Some(a), Some(s)) = (parts.first(), parts.get(1)) else { return T::Unknown };
                let args = named_children(*s).into_iter().map(|x| Arg { name: None, node: Some(x), spread: false, trailing: false }).collect();
                self.convention(file, n, &self.ex(file, *a), "get", args).map_or(T::Unknown, |h| self.convention_result(file, &h))
            }
            "field_access" => {
                let Some(o) = field(n, "object") else { return T::Unknown };
                let Some(m) = field(n, "field") else { return T::Unknown };
                if m.kind() == "this" {
                    return match self.ex(file, o) {
                        T::Static(i) => self.this_of(i),
                        _ => T::Unknown,
                    };
                }
                self.access(file, n, o, file.t(m), false)
            }
            "member_access_expression" | "qualified_name" => {
                let (Some(e), Some(m)) = (field(n, "expression").or_else(|| field(n, "qualifier")), field(n, "name")) else { return T::Unknown };
                if m.kind() == "generic_name" {
                    return match self.type_node(file, n) {
                        T::Cls(i, _) => T::Static(i),
                        _ => T::Unknown,
                    };
                }
                if e.kind() == "predefined_type" {
                    return match self.type_node(file, e) {
                        T::Cls(i, _) => self.member_field(&self.this_of(i), file.t(m)).unwrap_or(T::Unknown),
                        _ => T::Unknown,
                    };
                }
                self.access(file, n, e, file.t(m), false)
            }
            "generic_name" | "predefined_type" | "alias_qualified_name" => match self.type_node(file, n) {
                T::Cls(i, _) => T::Static(i),
                _ => T::Unknown,
            },
            "navigation_expression" => {
                let parts = named_children(n);
                let (Some(e), Some(s)) = (parts.first(), parts.get(1)) else { return T::Unknown };
                if file.t(*s).trim_start().starts_with("::") {
                    // `a.B::class`; `a.B::f` is a reference
                    if kid(*s, "simple_identifier").is_some() {
                        return T::Unknown;
                    }
                    let of = match self.ex(file, *e) {
                        T::Static(i) => self.this_of(i),
                        t => t.bare(),
                    };
                    return self.lib_type(f, "KClass", vec![of]);
                }
                let Some(m) = kid(*s, "simple_identifier") else { return T::Unknown };
                if e.kind() == "super_expression" {
                    let Some(i) = self.this_class(file, n) else { return T::Unknown };
                    return self.supers(i).list.iter().find_map(|s| self.member_field(s, file.t(m))).unwrap_or(T::Unknown);
                }
                self.access(file, n, *e, file.t(m), file.t(*s).trim_start().starts_with("?."))
            }
            "callable_reference" => {
                if !file.t(n).ends_with("::class") && !file.t(n).ends_with("class") {
                    return T::Unknown;
                }
                let of = kids().first().map_or(T::Unknown, |k| {
                    if is_ident(*k) && k.kind() != "type_identifier" {
                        match self.ex(file, *k) {
                            T::Static(i) => self.this_of(i),
                            t => t,
                        }
                    } else {
                        self.type_node(file, *k)
                    }
                });
                let written = file.t(n).split("::").next().unwrap_or("").trim().to_owned();
                let of = if of.known() || written.is_empty() { of } else { self.written(file, n, &written) };
                self.lib_type(f, "KClass", vec![of])
            }
            "object_literal" => self.type_of_decl(file, n).map_or(T::Unknown, |i| if anonymous_class(n) { T::Cls(i, Vec::new()) } else { T::Unknown }),
            "lambda_literal" | "anonymous_function" => {
                let wanted = self.wanted(file, n);
                if wanted.known() {
                    return wanted;
                }
                // a function value on its own: its parameters as written, its result from its body
                let ps: Option<Vec<T>> = self.lambda_params(file, n).unwrap_or_default().iter().map(|(_, t, _)| t.map(|t| self.type_node(file, t))).collect();
                ps.map_or(T::Unknown, |ps| T::Fun(None, ps, Box::new(self.lambda_result(file, n))))
            }
            "additive_expression" | "multiplicative_expression" | "range_expression" if f == Family::Kotlin => {
                let parts: Vec<Node> = all(n).into_iter().filter(|k| !k.is_extra()).collect();
                let [a, op, b] = parts.as_slice() else { return T::Unknown };
                let l = self.ex(file, *a);
                let Some(name) = kotlin_operator(file.t(*op)) else { return T::Unknown };
                let numbers = ["Int", "Long", "Double", "Float", "Short", "Byte"];
                if let (T::Cls(i, _), T::Cls(j, _)) = (&l, self.ex(file, *b)) {
                    let (x, y) = (self.ty(*i), self.ty(j));
                    if x.lib && y.lib && numbers.contains(&x.name.as_str()) && numbers.contains(&y.name.as_str()) {
                        if name == "rangeTo" || name == "rangeUntil" {
                            return if x.name == "Int" { self.std(f, "IntRange") } else { T::Unknown };
                        }
                        let widest = ["Double", "Float", "Long"].into_iter().find(|w| x.name == *w || y.name == *w).unwrap_or("Int");
                        return self.std(f, widest);
                    }
                }
                let args = vec![Arg { name: None, node: Some(*b), spread: false, trailing: false }];
                self.convention(file, n, &l, name, args).map_or(T::Unknown, |h| self.convention_result(file, &h))
            }
            "prefix_expression" => {
                let inner = kids().last().map_or(T::Unknown, |k| self.ex(file, *k));
                let sign = matches!(file.t(n).chars().next(), Some('-' | '+')) && !file.t(n).starts_with("--") && !file.t(n).starts_with("++");
                match &inner {
                    T::Cls(i, _) if self.ty(*i).lib && sign && matches!(self.ty(*i).name.as_str(), "Byte" | "Short") => self.std(f, "Int"),
                    T::Cls(i, _) if self.ty(*i).lib => inner,
                    t => {
                        let name = match file.t(n).chars().next() {
                            Some('!') => "not",
                            Some('-') => "unaryMinus",
                            Some('+') => "unaryPlus",
                            _ => return T::Unknown,
                        };
                        self.convention(file, n, t, name, Vec::new()).map_or(T::Unknown, |h| self.convention_result(file, &h))
                    }
                }
            }
            "binary_expression" => {
                let (Some(a), Some(b)) = (field(n, "left"), field(n, "right")) else { return T::Unknown };
                let op = field(n, "operator").map(|o| file.t(o)).unwrap_or("");
                let boolean = || T::ext(if f == Family::Java { "boolean" } else { "bool" });
                if matches!(op, "&&" | "||") {
                    return boolean();
                }
                let (l, r) = (self.ex(file, a), self.ex(file, b));
                if op == "??" {
                    if !l.known() {
                        return T::Unknown;
                    }
                    return self.join(file, vec![l.bare(), r.bare()]);
                }
                let string = |t: &T| matches!(t, T::Cls(i, _) if self.ty(*i).lib && self.ty(*i).name == "String");
                if op == "+" && (string(&l) || string(&r)) {
                    return self.std(f, "String");
                }
                if f == Family::CSharp {
                    if let Some((_, t)) = self.operator(file, n, op, &l, Some(&r)) {
                        return t;
                    }
                }
                if matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") {
                    return boolean();
                }
                let enumeration = |t: &T| matches!(t, T::Cls(i, _) if self.cls(*i).kind == "enum");
                let number = |t: &T| matches!(t, T::Ext(n, _) if numeric(n).is_some());
                if f == Family::CSharp {
                    match op {
                        "+" | "-" if enumeration(&l) && number(&r) => return l,
                        "+" if number(&l) && enumeration(&r) => return r,
                        "|" | "&" | "^" if enumeration(&l) && l == r => return l,
                        _ => {}
                    }
                }
                let (l, r) = (self.unbox(&l), self.unbox(&r));
                if f == Family::Java && !(l.known() && r.known()) {
                    return self.partly_known(op, &l, &r);
                }
                let (T::Ext(x, _), T::Ext(y, _)) = (&l, &r) else { return T::Unknown };
                if matches!(op, "<<" | ">>" | ">>>") {
                    // the type of the left operand alone
                    return promoted(x).map_or(T::Unknown, T::ext);
                }
                if x == y && matches!(x.as_str(), "bool" | "boolean") && matches!(op, "&" | "|" | "^") {
                    return l;
                }
                // C#: a constant takes the unsigned type of the other operand
                let fixed = |t: &str, k: Node| f == Family::CSharp && t == "int" && matches!(self.constant(file, k), Some(Some(v)) if v >= 0);
                match (x.as_str(), y.as_str()) {
                    ("uint" | "ulong", t) if fixed(t, b) => l,
                    (t, "uint" | "ulong") if fixed(t, a) => r,
                    (x, y) => binary(f, x, y).map_or(T::Unknown, T::ext),
                }
            }
            "prefix_unary_expression" | "unary_expression" | "update_expression" => {
                let inner = kids().last().map_or(T::Unknown, |k| self.ex(file, *k));
                let t = file.t(n);
                if t.starts_with("++") || t.starts_with("--") || kind == "update_expression" {
                    return inner;
                }
                if f == Family::CSharp && matches!(inner, T::Cls(..)) && matches!(t.chars().next(), Some('!' | '-' | '+' | '~')) {
                    return self.operator(file, n, &t[..1], &inner, None).map_or(T::Unknown, |x| x.1);
                }
                match t.chars().next() {
                    Some('!') => T::ext(if f == Family::Java { "boolean" } else { "bool" }),
                    // unary numeric promotion (JLS 5.6.1, C# 12.4.7.2)
                    Some('-' | '+' | '~') if f == Family::Java && !inner.known() => {
                        T::ext(if t.starts_with('~') || is_marker(&inner, INTEGRAL) { INTEGRAL } else { NUMBER })
                    }
                    Some('-' | '+' | '~') => match self.unbox(&inner) {
                        T::Ext(x, _) if x == "uint" && t.starts_with('-') => T::ext("long"),
                        T::Ext(x, _) => promoted(&x).map_or(T::Unknown, T::ext),
                        T::Opt(_) => T::Unknown,
                        _ => T::Unknown,
                    },
                    _ => inner,
                }
            }
            "query_expression" => {
                let last = kids().last().copied();
                match last.filter(|k| k.kind() == "select_clause").and_then(last_value) {
                    Some(e) => self.lib_type(f, "IEnumerable", vec![self.ex(file, e)]),
                    None => T::Unknown,
                }
            }
            "collection_expression" => self.wanted(file, n),
            _ => T::Unknown,
        }
    }

    /// C# `a?.b`: a value type becomes nullable.
    fn lifted(&self, t: T) -> T {
        if self.value_type(&t) && !matches!(t, T::Opt(_)) && !matches!(&t, T::Ext(n, _) if n == "void") { T::Opt(Box::new(t)) } else { t }
    }

    /// Java: the primitive a boxed value stands for in arithmetic.
    fn unbox(&self, t: &T) -> T {
        match t {
            T::Cls(i, _) if self.ty(*i).f == Family::Java && self.ty(*i).lib => unboxed(&self.ty(*i).name).map_or_else(|| t.clone(), T::ext),
            _ => t.clone(),
        }
    }

    /// a Java arithmetic expression of which an operand is not known (JLS 5.6.2, 15.17 to 15.22). `+` with
    /// an unknown operand may join strings.
    fn partly_known(&self, op: &str, l: &T, r: &T) -> T {
        let is = |t: &T, n: &str| matches!(t, T::Ext(m, _) if m == n);
        let number = |t: &T| is(t, NUMBER) || is(t, INTEGRAL) || matches!(t, T::Ext(n, _) if numeric(n).is_some());
        let whole = |t: &T| is(t, INTEGRAL) || matches!(t, T::Ext(n, _) if numeric(n).is_some_and(|k| k <= 6));
        match op {
            "+" if !(number(l) && number(r)) => T::Unknown,
            "+" | "-" | "*" | "/" | "%" => match () {
                _ if is(l, "double") || is(r, "double") => T::ext("double"),
                _ if whole(l) && whole(r) => T::ext(INTEGRAL),
                _ => T::ext(NUMBER),
            },
            "<<" | ">>" | ">>>" => match l {
                T::Ext(x, _) if numeric(x).is_some() => promoted(x).map_or(T::Unknown, T::ext),
                _ => T::ext(INTEGRAL),
            },
            // of integers, unless both operands are booleans
            "&" | "|" | "^" if number(l) || number(r) => T::ext(if is(l, "long") || is(r, "long") { "long" } else { INTEGRAL }),
            _ => T::Unknown,
        }
    }

    /// The type of a choice between two values. Numbers: JLS 15.25.2 (a constant `int` takes the narrow type of the other
    /// operand, else both are promoted); C# 12.18: the type the other converts to.
    fn either(&self, file: &File, nodes: Vec<Node>) -> T {
        let f = file.f;
        let types: Vec<T> = nodes.iter().map(|n| self.ex(file, *n)).collect();
        let thrown = |t: &T| matches!(t, T::Ext(n, _) if n == NOTHING);
        let live: Vec<usize> = (0..types.len()).filter(|i| !thrown(&types[*i])).collect();
        let [i, j] = live.as_slice() else { return self.join(file, types) };
        let (a, b) = (&types[*i], &types[*j]);
        if a == b {
            return a.clone();
        }
        let (x, y) = (self.unbox(a), self.unbox(b));
        let number = |t: &T| matches!(t, T::Ext(n, _) if numeric(n).is_some());
        if number(&x) && number(&y) {
            let (T::Ext(p, _), T::Ext(q, _)) = (&x, &y) else { return T::Unknown };
            if f == Family::CSharp {
                let small = |t: &str, k: Node| t == "int" && self.constant(file, k).is_some();
                // no constant converts to `char`
                let narrow = |t: &str| t != "char" && numeric(t) < numeric("int");
                return match (widens(f, p, q), widens(f, q, p)) {
                    // a constant converts both ways
                    _ if small(p, nodes[*i]) && narrow(q) || small(q, nodes[*j]) && narrow(p) => T::Unknown,
                    (true, false) => y,
                    (false, true) => x,
                    _ => T::Unknown,
                };
            }
            if p == q {
                return x;
            }
            let narrow = |t: &str| matches!(t, "byte" | "short" | "char");
            for (t, of, k) in [(p, q, nodes[*j]), (q, p, nodes[*i])] {
                if narrow(t) && of == "int" {
                    match self.constant(file, k) {
                        Some(Some(v)) if range_of(if t == "byte" { "sbyte" } else { t }).is_some_and(|(low, high)| low <= v && v <= high) => return T::ext(t),
                        Some(None) => return T::Unknown,
                        _ => {}
                    }
                }
            }
            return match (p.as_str(), q.as_str()) {
                ("byte", "short") | ("short", "byte") => T::ext("short"),
                (p, q) => binary(f, p, q).map_or(T::Unknown, T::ext),
            };
        }
        if f == Family::Java && (number(a) || number(b) || matches!(a, T::Ext(n, _) if n == "boolean") || matches!(b, T::Ext(n, _) if n == "boolean")) {
            if x == y {
                return x;
            }
            // one primitive, one reference: boxed
            let boxes = |t: &T| match t {
                T::Ext(n, _) => boxed(n).map_or_else(|| t.clone(), |b| self.std(f, b)),
                _ => t.clone(),
            };
            return match (boxes(a), boxes(b)) {
                (T::Null, t) | (t, T::Null) => t,
                (p, q) => self.join(file, vec![p, q]),
            };
        }
        self.join(file, types)
    }

    /// `a[i]`, `a[from..to]`: a range gives a part of a string or of an array, of the same type.
    fn csharp_element(&self, file: &File, n: Node, of: &T) -> T {
        let list = field(n, "subscript").or_else(|| kid(n, "bracketed_argument_list")).or_else(|| kid(n, "element_binding_expression"));
        let mut inside = list.map(named_children).unwrap_or_default();
        let mut range = false;
        while let Some(x) = inside.pop() {
            match x.kind() {
                "range_expression" => range = true,
                "argument" | "bracketed_argument_list" => inside.extend(named_children(x)),
                // a value of the type `Range` may be written as a name
                "identifier" | "member_access_expression" | "invocation_expression" | "conditional_expression" => {
                    let t = self.ex(file, x);
                    if matches!(&t, T::Ext(n, _) if n == "Range") {
                        range = true;
                    }
                }
                _ => {}
            }
        }
        match of {
            _ if !range => self.csharp_index(of),
            T::Cls(i, _) if self.ty(*i).lib && matches!(self.ty(*i).name.as_str(), "String" | "ArrayOf" | "Span" | "ReadOnlySpan") => of.clone(),
            _ => T::Unknown,
        }
    }

    pub(super) fn csharp_index(&self, t: &T) -> T {
        if let T::Cls(i, args) = t {
            for (j, a, _) in self.up(*i, args).0 {
                let c = self.cls(j);
                match c.indexers.as_slice() {
                    [] => {}
                    [one] => return subst(&self.field_value(one, j), &self.sub_of(j, &a)),
                    many => {
                        let mut all = many.iter().map(|x| self.field_value(x, j));
                        let first = all.next().unwrap_or(T::Unknown);
                        return if all.all(|t| t == first) { subst(&first, &self.sub_of(j, &a)) } else { T::Unknown };
                    }
                }
            }
            if self.ty(*i).lib && self.ty(*i).name == "String" {
                return T::ext("char");
            }
            if self.ty(*i).lib && matches!(self.ty(*i).name.as_str(), "Span" | "ReadOnlySpan") {
                return args.first().cloned().map_or(T::Unknown, read);
            }
        }
        T::Unknown
    }

    // --- decisions -----------------------------------------------------------------------------------------------

    /// The call node of an open site: the one at its byte range.
    pub(super) fn site_node<'t>(&self, file: &'t File, site: &Value) -> Option<Node<'t>> {
        let start = match site["startByte"].as_u64() {
            Some(b) => b as usize,
            // Java sites carry the line and the column (from 1)
            None => {
                let line = site["startLine"].as_u64().or(site["line"].as_u64())?.checked_sub(1)? as usize;
                let from = if line == 0 { 0 } else { file.src.bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').nth(line - 1)?.0 + 1 };
                from + (site["column"].as_u64()? as usize).checked_sub(1)?
            }
        };
        let end = site["endByte"].as_u64().map(|e| e as usize);
        let (line, column) = (site["endLine"].as_u64(), site["endColumn"].as_u64());
        let mut n = Some(file.root().descendant_for_byte_range(start, start + 1)?);
        let mut out = None;
        while let Some(x) = n {
            if x.start_byte() < start {
                break;
            }
            if call_kinds(file.f).contains(&x.kind()) || x.kind() == "value_arguments" && x.parent().is_some_and(|p| p.kind() == "enum_entry") {
                let here = match (end, line, column) {
                    (Some(e), _, _) => x.end_byte() == e,
                    (_, Some(l), Some(c)) => x.end_position().row as u64 + 1 == l && x.end_position().column as u64 + 1 == c,
                    _ => false,
                };
                if here {
                    out = Some(if x.kind() == "value_arguments" { x.parent().unwrap() } else { x });
                }
            }
            n = x.parent();
        }
        out
    }

    /// Whether the source holds the call of a site.
    pub(super) fn locates(&self, path: &str, site: &Value) -> bool {
        self.reading(path, site["branch"].as_u64().unwrap_or(0) as usize).is_some_and(|file| self.site_node(&file, site).is_some())
    }

    /// The decision for one open site.
    pub(in crate::watcher::type_flow) fn decide(&self, path: &str, site: &Value) -> Option<Decision> {
        if site["kind"].as_str() == Some("reference") {
            return None;
        }
        let file = self.reading(path, site["branch"].as_u64().unwrap_or(0) as usize)?;
        let n = self.site_node(&file, site)?;
        self.fuel.set(FUEL);
        self.cut.set(false);
        let h = self.hit(&file, n);
        let class = |t: &T| -> Option<Decision> {
            let T::Cls(i, _) = t else { return None };
            let t = self.ty(*i);
            let wanted = matches!(n.kind(), "object_creation_expression" | "implicit_object_creation_expression" | "constructor_invocation" | "enum_entry") || file.f == Family::Kotlin && n.kind() == "call_expression";
            // `new I() { … }`: the interface the body implements
            (wanted && !t.name.is_empty() && self.cls(*i).kind != "delegate" && (self.cls(*i).kind != "interface" || anonymous_class(n))).then_some(())?;
            Some(Decision::Edge(self.node_for(*i, path).or(t.id)?, "construct"))
        };
        // a stand-in for a platform type (`namespace System` under `#if !NET8_0_OR_GREATER`): a call that is not under `#if`
        // itself reaches the platform's member in the other builds
        let stand_in = |i: usize| self.funs[i].polyfill && self.funs[i].path != path && site["guarded"].as_bool() != Some(true);
        match &h {
            Hit::One(c) => match &c.what {
                What::Fun(f) => {
                    let fun = &self.funs[*f];
                    let id = fun.id?;
                    if stand_in(*f) {
                        return None;
                    }
                    Some(Decision::Edge(id, flow_of(&self.call(&file, n)?)))
                }
                What::Ctor(i, ctor) => {
                    if ctor.is_some_and(stand_in) {
                        return None;
                    }
                    let id = ctor.and_then(|f| self.funs[f].id).or_else(|| self.node_for(*i, path))?;
                    Some(Decision::Edge(id, "construct"))
                }
            },
            // several constructors remain possible: the class is certain
            Hit::Many(cs) => match &cs[0].what {
                What::Ctor(i, _) if cs.iter().all(|c| matches!(c.what, What::Ctor(j, _) if j == *i)) => {
                    // the part of the class that declares them
                    let declared: Vec<&FunN> = cs.iter().filter_map(|c| match c.what { What::Ctor(_, Some(f)) => Some(&self.funs[f]), _ => None }).collect();
                    let t = self.ty(*i);
                    if t.nodes.len() < 2 || file.f != Family::CSharp || declared.len() < cs.len() {
                        return class(&T::Cls(*i, Vec::new()));
                    }
                    let mut parts: Vec<NodeId> = declared.iter().filter_map(|x| {
                        t.parts.iter().zip(&t.nodes).filter(|((p, start), _)| *p == x.path && *start <= x.start).max_by_key(|((_, start), _)| *start).map(|(_, n)| n.1)
                    }).collect();
                    parts.dedup();
                    match parts.as_slice() {
                        [one] => Some(Decision::Edge(*one, "construct")),
                        _ => None,
                    }
                }
                // one declaration per build configuration
                What::Fun(_) => {
                    let funs: Vec<&FunN> = cs.iter().filter_map(|c| match c.what { What::Fun(f) => Some(&self.funs[f]), _ => None }).collect();
                    let types = |c: &Cand| c.sig.params.iter().map(|p| subst(&p.ty, &c.sub)).collect::<Vec<_>>();
                    let same = cs.iter().all(|c| c.depth == cs[0].depth && types(c) == types(&cs[0]) && types(c).iter().all(T::known));
                    let ids: Vec<NodeId> = funs.iter().filter(|x| x.conditional).filter_map(|x| x.id).collect();
                    if same && ids.len() == cs.len() { Some(Decision::Alternatives(ids, "cfg_alternative")) } else { self.typed(&file, n) }
                }
                _ => self.typed(&file, n),
            },
            Hit::Val(t) if matches!(self.call(&file, n)?.recv, R::New(_) | R::Base(_)) => class(t),
            Hit::Val(_) => None,
            Hit::Made(i, _) => Some(Decision::Edge(self.node_for(*i, path)?, "generated_member")),
            Hit::No => self.typed(&file, n),
        }
    }

    /// Whether `function` is a member of the companion of the class `class`.
    pub(super) fn companion_invoke(&self, class: NodeId, function: NodeId) -> bool {
        let Some(companion) = self.node_type.get(&class).and_then(|i| self.cls(*i).companion) else { return false };
        self.cls(companion).funs.get("invoke").is_some_and(|l| l.iter().any(|f| self.funs[*f].id == Some(function)))
    }

    /// The proven class of the receiver of a call that stays open (it orders the candidates).
    pub(super) fn typed(&self, file: &File, n: Node) -> Option<Decision> {
        let R::Expr(e, _) = self.call(file, n)?.recv else { return None };
        let T::Cls(i, _) = self.ex(file, e).bare() else { return None };
        let t = self.ty(i);
        (!t.lib && !t.name.is_empty()).then(|| Decision::Typed(t.name.clone(), "receiver_type"))
    }

    /// (operators as calls): the operator functions of the repository the expressions of a file run
    /// (`a + b`, `a[i]`): (expression, target).
    pub(in crate::watcher::type_flow) fn operators(&self, path: &str) -> Vec<(usize, usize, usize, NodeId, String)> {
        let Some(file) = self.file(path) else { return Vec::new() };
        let mut out = Vec::new();
        let mut stack = vec![file.root()];
        while let Some(n) = stack.pop() {
            stack.extend(named_children(n));
            let parts: Vec<Node> = all(n).into_iter().filter(|k| !k.is_extra()).collect();
            let hit = match (file.f, n.kind()) {
                (Family::CSharp, "binary_expression") => {
                    let [a, op, b] = parts.as_slice() else { continue };
                    if matches!(file.t(*op), "&&" | "||" | "??") {
                        continue;
                    }
                    self.fuel.set(FUEL);
                    self.operator(&file, n, file.t(*op), &self.ex(&file, *a), Some(&self.ex(&file, *b))).map(|(c, _)| (Hit::One(c), file.t(*op).to_owned()))
                }
                (Family::Kotlin, "additive_expression" | "multiplicative_expression" | "range_expression") => {
                    let [a, op, b] = parts.as_slice() else { continue };
                    let Some(name) = kotlin_operator(file.t(*op)) else { continue };
                    self.fuel.set(FUEL);
                    self.convention(&file, n, &self.ex(&file, *a), name, vec![Arg { name: None, node: Some(*b), spread: false, trailing: false }]).map(|h| (h, name.to_owned()))
                }
                (Family::Kotlin, "indexing_expression") => {
                    let [a, s] = parts.as_slice() else { continue };
                    self.fuel.set(FUEL);
                    let args = named_children(*s).into_iter().map(|x| Arg { name: None, node: Some(x), spread: false, trailing: false }).collect();
                    self.convention(&file, n, &self.ex(&file, *a), "get", args).map(|h| (h, "get".to_owned()))
                }
                _ => None,
            };
            if let Some((Hit::One(Cand { what: What::Fun(f), .. }), name)) = hit {
                if let Some(id) = self.funs[f].id {
                    out.push((n.start_byte(), n.end_byte(), n.start_position().row + 1, id, name));
                }
            }
        }
        out.sort();
        out
    }

    // --- functions used as values ---------------------------------------------------------------

    /// The candidate a function value names: the only one, or the one the functional type of its place selects. `unbound`:
    /// written `Type::m`, the first parameter of the functional type may be the receiver.
    pub(super) fn value_target(&self, file: &File, n: Node, cands: Vec<Cand>, unbound: Option<&T>) -> Option<Cand> {
        let mut cands: Vec<Cand> = cands.into_iter().filter(|c| self.accessible(file, n, c)).collect();
        if cands.len() == 1 {
            return cands.pop();
        }
        let (recv, ps, _) = self.function(&self.wanted(file, n))?;
        let given: Vec<T> = recv.into_iter().chain(ps).collect();
        if !given.iter().all(T::known) {
            return None;
        }
        let mut fitting: Vec<(Cand, bool)> = Vec::new();
        for c in cands {
            let taken = |ps: &[T]| -> Option<bool> {
                if ps.len() != c.sig.params.len() || c.sig.params.iter().any(|p| p.vararg) {
                    return None;
                }
                let mut open = c.sub.clone();
                open.extend(c.sig.keys.iter().filter(|k| !c.sub.iter().any(|(x, _)| x == *k)).map(|k| (k.clone(), T::Var(format!("{LOOSE}{k}")))));
                let types: Vec<T> = c.sig.params.iter().map(|p| subst(&p.ty, &open)).collect();
                match types.iter().zip(ps).map(|(p, g)| self.fit(file.f, g, p, true)).collect::<Vec<_>>() {
                    fits if fits.iter().all(|x| *x == Fit::Yes) => Some(types.iter().zip(ps).all(|(p, g)| p == g)),
                    fits if fits.contains(&Fit::No) => None,
                    _ => Some(false),
                }
            };
            let bound = if unbound.is_none() || c.sig.is_static || matches!(c.what, What::Ctor(..)) { taken(&given) } else { None };
            let free = match (unbound, given.split_first()) {
                (Some(t), Some((first, rest))) if !c.sig.is_static && !matches!(c.what, What::Ctor(..)) && self.fit(file.f, first, t, true) == Fit::Yes => taken(rest),
                _ => None,
            };
            if let Some(exact) = bound.or(free) {
                fitting.push((c, exact));
            }
        }
        if fitting.len() == 1 {
            return fitting.pop().map(|x| x.0);
        }
        let mut exact: Vec<Cand> = fitting.into_iter().filter(|x| x.1).map(|x| x.0).collect();
        (exact.len() == 1).then(|| exact.remove(0))
    }

    /// The members or functions a name used as a function value may mean, from the nearest scope that has one.
    pub(super) fn value_candidates(&self, file: &File, n: Node, name: &str) -> Option<Vec<Cand>> {
        let cand = |i: usize| -> Option<Cand> { Some(Cand { what: What::Fun(i), sig: self.sig(i)?, sub: Vec::new(), depth: 0 }) };
        let mut from = n;
        loop {
            match self.bind(file, name, from) {
                Bind::Local(d) => return Some(cand(*self.fun_at.get(&(file.path.clone(), d.start_byte()))?).into_iter().collect()),
                Bind::Ty(_) | Bind::Unknown | Bind::Type(_) => return None,
                Bind::Class(x) => {
                    if file.f == Family::CSharp {
                        let i = self.type_of_decl(file, x)?;
                        let t = self.this_of(i);
                        if self.member_field(&t, name).is_some() {
                            return None;
                        }
                        let found = self.members(&t, name);
                        if !found.is_empty() {
                            return Some(found);
                        }
                        if self.unseen(i, name) {
                            return None;
                        }
                    }
                    from = x;
                }
                Bind::Top => break,
            }
        }
        if file.f == Family::CSharp {
            let within = self.class_around(file, n).and_then(|i| self.node_for(i, &file.path));
            let mut found = Vec::new();
            for ids in self.cs.as_ref()?.static_imports(&file.path, within)? {
                let i = ids.iter().find_map(|id| self.node_type.get(id).copied())?;
                found.extend(self.members(&self.this_of(i), name).into_iter().filter(|m| m.sig.is_static && m.depth == 0));
            }
            return Some(found);
        }
        for level in self.receivers(file, n) {
            let Level::Is(t) = level else { return None };
            let found = self.members(&t, name);
            if !found.is_empty() {
                return Some(found);
            }
            if self.member_field(&t, name).is_some() {
                return None;
            }
            let T::Cls(i, _) = t.bare() else { return None };
            if self.up(i, &[]).0.iter().any(|(j, _, _)| !self.supers(*j).ext.is_empty()) {
                return None;
            }
        }
        let kf = *self.kt_file.get(&file.path)?;
        let levels = self.kt.as_ref()?.borrow().visible(kf, name);
        for level in levels {
            let mut found: Vec<Cand> = Vec::new();
            for d in &level.decls {
                if let Some(&i) = self.kt_fun.get(d) {
                    found.extend(cand(i).filter(|c| c.sig.recv.is_none()));
                } else if let Some(&i) = self.kt_type.get(d) {
                    found.extend(self.ctor_cands(i, &[]));
                } else {
                    // a property or an alias of that name
                    return None;
                }
            }
            if !found.is_empty() {
                return Some(found);
            }
            if level.external || level.library && !level.star {
                return None;
            }
        }
        None
    }

    /// C#: the methods an expression used as a value may name.
    pub(super) fn group(&self, file: &File, n: Node) -> Option<Vec<Cand>> {
        match n.kind() {
            "member_access_expression" => {
                let (e, m) = (field(n, "expression")?, field(n, "name")?);
                let name = file.t(if m.kind() == "generic_name" { kid(m, "identifier")? } else { m });
                let cands = if e.kind() == "base" {
                    let i = self.this_class(file, n)?;
                    self.supers(i).list.iter().flat_map(|s| self.members(s, name)).collect()
                } else {
                    match self.ex(file, e) {
                        T::Static(i) => self.members(&self.this_of(i), name).into_iter().filter(|c| c.sig.is_static).collect(),
                        T::Unknown => return None,
                        t => {
                            let t = t.bare();
                            if self.member_field(&t, name).is_some() {
                                return None;
                            }
                            self.members(&t, name)
                        }
                    }
                };
                Some(cands)
            }
            _ => {
                let name = file.t(if n.kind() == "generic_name" { kid(n, "identifier")? } else { n });
                self.value_candidates(file, n, name)
            }
        }
    }

    pub(super) fn function_value(&self, file: &File, n: Node) -> Option<Cand> {
        let f = file.f;
        if f == Family::CSharp {
            return self.value_target(file, n, self.group(file, n)?, None);
        }
        // `T::m`, `x::m`, `this::m`, `super::m`, `T::new`, `::f`
        let kids = all(n).into_iter().filter(|k| !k.is_extra()).collect::<Vec<_>>();
        let (owner, name) = if n.kind() == "navigation_expression" {
            let parts = named_children(n);
            (parts.first().copied(), kid(*parts.get(1)?, "simple_identifier")?)
        } else {
            let at = kids.iter().position(|k| k.kind() == "::")?;
            ((at > 0).then(|| kids[0]), *kids.last()?)
        };
        let Some(owner) = owner else { return self.value_target(file, n, self.value_candidates(file, n, file.t(name))?, None) };
        if name.kind() == "new" {
            let T::Cls(i, args) = self.type_node(file, owner) else { return None };
            if self.cls(i).kind == "interface" {
                return None;
            }
            return self.value_target(file, n, self.ctor_cands(i, &args), None);
        }
        let name = file.t(name);
        if matches!(owner.kind(), "super" | "super_expression") {
            let i = self.this_class(file, n)?;
            let cands = self.supers(i).list.iter().filter(|s| !self.top(s)).flat_map(|s| self.members(s, name)).collect();
            return self.value_target(file, n, cands, None);
        }
        // a name is a value when one is bound, else a type
        let value = if owner.kind() == "type_identifier" { self.name(file, file.t(owner), owner) } else { self.ex(file, owner) };
        let (t, unbound) = match value {
            T::Static(i) => (self.this_of(i), true),
            T::Unknown if matches!(owner.kind(), "generic_type" | "scoped_type_identifier" | "type_identifier" | "user_type") => (self.type_node(file, owner), true),
            t => (t.bare(), false),
        };
        if !matches!(t, T::Cls(..) | T::Var(_)) {
            return None;
        }
        let mut cands = self.members(&t, name);
        if f == Family::Kotlin {
            if self.member_field(&t, name).is_some() {
                return None;
            }
            if cands.is_empty() {
                // an extension function of the type
                let kf = *self.kt_file.get(&file.path)?;
                let levels = self.kt.as_ref()?.borrow().visible(kf, name);
                for level in levels {
                    cands = level.decls.iter().filter_map(|d| self.kt_fun.get(d)).filter_map(|&i| Some(Cand { what: What::Fun(i), sig: self.sig(i)?, sub: Vec::new(), depth: 0 }))
                        .filter(|c| c.sig.recv.as_ref().is_some_and(|r| self.fit(f, &t, r, true) == Fit::Yes)).collect();
                    if !cands.is_empty() {
                        break;
                    }
                }
            }
        }
        self.value_target(file, n, cands, unbound.then_some(&t))
    }

    /// C#: whether an expression stands where a value is taken (an argument, the right of an assignment, a result), not
    /// where a name is called, declared or accessed.
    pub(super) fn value_place(&self, file: &File, n: Node) -> bool {
        let Some(p) = n.parent() else { return false };
        match p.kind() {
            "argument" => {
                if field(p, "name").is_some_and(|k| same(k, n)) {
                    return false;
                }
                let call = p.parent().and_then(|l| l.parent());
                !call.and_then(|c| field(c, "function")).is_some_and(|k| file.t(k) == "nameof")
            }
            "assignment_expression" => field(p, "right").is_some_and(|k| same(k, n)),
            "variable_declarator" => !field(p, "name").is_some_and(|k| same(k, n)),
            "conditional_expression" => !field(p, "condition").is_some_and(|k| same(k, n)),
            "cast_expression" => field(p, "value").is_some_and(|k| same(k, n)),
            "property_declaration" => field(p, "value").is_some_and(|k| same(k, n)),
            "return_statement" | "arrow_expression_clause" | "parenthesized_expression" | "initializer_expression" | "expression_element" => true,
            "lambda_expression" => field(p, "body").is_some_and(|k| same(k, n)),
            "switch_expression_arm" => named_children(p).last().is_some_and(|k| same(*k, n)),
            "binary_expression" => field(p, "operator").is_some_and(|o| matches!(file.t(o), "??" | "+" | "-")),
            _ => false,
        }
    }

    /// The functions of the repository a file uses as values.
    pub(in crate::watcher::type_flow) fn references(&self, path: &str) -> Vec<Reference> {
        let Some(file) = self.file(path) else { return Vec::new() };
        let mut out = Vec::new();
        if file.f != Family::CSharp && !file.src.bytes.windows(2).any(|w| w == b"::") {
            return out;
        }
        let mut stack = vec![file.root()];
        while let Some(n) = stack.pop() {
            stack.extend(named_children(n));
            let candidate = match file.f {
                Family::CSharp => matches!(n.kind(), "identifier" | "generic_name" | "member_access_expression") && {
                    let last = file.t(n).rsplit('.').next().unwrap_or("").split('<').next().unwrap_or("").trim();
                    self.function_names.contains(last) && self.value_place(&file, n) && !self.ex(&file, n).known()
                },
                _ => self.is_reference(&file, n),
            };
            if !candidate {
                continue;
            }
            self.fuel.set(FUEL);
            let Some(c) = self.function_value(&file, n) else { continue };
            let target = match c.what {
                What::Fun(f) => self.funs[f].id,
                What::Ctor(i, f) => f.and_then(|f| self.funs[f].id).or_else(|| self.node_for(i, &file.path)),
            };
            let Some(target) = target else { continue };
            let at = n.start_position();
            out.push(Reference { start: n.start_byte(), end: n.end_byte(), line: at.row + 1, column: at.column + 1, target, written: file.t(n).chars().take(200).collect() });
        }
        out.sort_by_key(|r| (r.start, r.end));
        out
    }

    /// The innermost declaration node around a byte range of a file.
    pub(in crate::watcher::type_flow) fn caller(&self, path: &str, start: usize, end: usize) -> Option<NodeId> {
        self.callers.get(path)?.iter().filter(|(s, e, _)| *s <= start && end <= *e).min_by_key(|(s, e, _)| e - s).map(|x| x.2)
    }

    /// Whether the repository declares operator functions of a language.
    pub(in crate::watcher::type_flow) fn has_operators(&self, f: Family) -> bool {
        match f {
            Family::CSharp => self.funs.iter().any(|x| x.id.is_some() && x.name.starts_with("operator")),
            Family::Kotlin => self.funs.iter().any(|x| x.id.is_some() && x.path.ends_with(".kt") && matches!(x.name.as_str(), "plus" | "minus" | "times" | "div" | "rem" | "get" | "rangeTo")),
            _ => false,
        }
    }
}

pub(super) fn kotlin_operator(op: &str) -> Option<&'static str> {
    Some(match op {
        "+" => "plus",
        "-" => "minus",
        "*" => "times",
        "/" => "div",
        "%" => "rem",
        ".." => "rangeTo",
        "..<" => "rangeUntil",
        _ => return None,
    })
}

/// C#: the local function `name` a statement declares, or one an `#if` group holds.
fn local_function_in<'t>(file: &File, s: Node<'t>, name: &str) -> Option<Node<'t>> {
    if s.kind() == "local_function_statement" {
        return field(s, "name").filter(|n| file.t(*n) == name).map(|_| s);
    }
    if !s.kind().starts_with("preproc_") {
        return None;
    }
    named_children(s).into_iter().find_map(|k| local_function_in(file, k, name))
}

/// The property of an accessor (the grammar ends a property at a newline: its accessors may follow it); a property itself.
pub(super) fn property_of(n: Node) -> Option<Node> {
    if n.kind() == "property_declaration" {
        return Some(n);
    }
    if let Some(p) = n.parent().filter(|p| p.kind() == "property_declaration") {
        return Some(p);
    }
    let mut at = n.prev_named_sibling();
    while let Some(p) = at {
        match p.kind() {
            "property_declaration" => return Some(p),
            "getter" | "setter" => {}
            _ if p.is_extra() => {}
            _ => return None,
        }
        at = p.prev_named_sibling();
    }
    None
}

pub(super) fn flow_of(c: &Call) -> &'static str {
    match c.recv {
        R::None => "implicit_member",
        R::Expr(..) => "receiver_type",
        R::Super(_) => "super_class",
        R::Deleg(_) | R::Base(_) => "constructor_delegation",
        R::New(_) => "construct",
    }
}

pub(super) fn java_pattern<'t>(p: Node<'t>, out: &mut Vec<Designation<'t>>) {
    match p.kind() {
        "type_pattern" | "record_pattern_component" => {
            let kids = named_children(p);
            if let Some(name) = kids.iter().rev().find(|k| k.kind() == "identifier") {
                out.push((*name, kids.iter().copied().find(|k| k.id() != name.id() && !k.kind().ends_with("annotation") && k.kind() != "modifiers")));
            }
        }
        _ => {
            for k in named_children(p) {
                java_pattern(k, out);
            }
        }
    }
}

/// Java: the pattern variables a condition introduces when it is `want`.
pub(super) fn java_facts<'t>(src: &[u8], c: Node<'t>, want: bool, out: &mut Vec<Designation<'t>>) {
    match c.kind() {
        "parenthesized_expression" => {
            for k in named_children(c) {
                java_facts(src, k, want, out);
            }
        }
        "unary_expression" if text(c, src).starts_with('!') => {
            if let Some(o) = field(c, "operand") {
                java_facts(src, o, !want, out);
            }
        }
        "binary_expression" => {
            let op = field(c, "operator").map(|o| text(o, src)).unwrap_or("");
            if op == "&&" && want || op == "||" && !want {
                for k in [field(c, "left"), field(c, "right")].into_iter().flatten() {
                    java_facts(src, k, want, out);
                }
            }
        }
        "instanceof_expression" if want => {
            if let Some(name) = field(c, "name") {
                out.push((name, field(c, "right")));
            }
            if let Some(p) = field(c, "pattern") {
                java_pattern(p, out);
            }
        }
        _ => {}
    }
}

pub(super) fn java_binder<'t>(src: &[u8], x: Node<'t>, child: Node<'t>) -> Vec<Designation<'t>> {
    let mut out = Vec::new();
    let is = |name: &str| field(x, name).is_some_and(|f| same(f, child));
    match x.kind() {
        "binary_expression" if is("right") => {
            let op = field(x, "operator").map(|o| text(o, src)).unwrap_or("");
            if let (Some(l), true) = (field(x, "left"), matches!(op, "&&" | "||")) {
                java_facts(src, l, op == "&&", &mut out);
            }
        }
        "if_statement" | "ternary_expression" | "while_statement" | "for_statement" => {
            if let Some(c) = field(x, "condition") {
                if is("consequence") || is("body") || is("update") {
                    java_facts(src, c, true, &mut out);
                } else if is("alternative") {
                    java_facts(src, c, false, &mut out);
                }
            }
        }
        "switch_rule" | "switch_block_statement_group" | "switch_label" => {
            let labels: Vec<Node> = if x.kind() == "switch_label" { vec![x] } else { named_children(x).into_iter().filter(|k| k.kind() == "switch_label").collect() };
            for p in labels.into_iter().flat_map(named_children).filter(|k| k.kind() == "pattern" && !inside(child, *k)) {
                java_pattern(p, &mut out);
            }
        }
        _ => {}
    }
    out
}

/// The names a statement before the use introduces for the rest of its block.
pub(super) fn java_after<'t>(src: &[u8], s: Node<'t>) -> Vec<Designation<'t>> {
    let mut out = Vec::new();
    match s.kind() {
        "if_statement" if field(s, "alternative").is_none() && field(s, "consequence").is_some_and(leaves) => {
            if let Some(c) = field(s, "condition") {
                java_facts(src, c, false, &mut out);
            }
        }
        "while_statement" => {
            if let Some(c) = field(s, "condition") {
                java_facts(src, c, false, &mut out);
            }
        }
        _ => {}
    }
    out
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the calls of the static evaluator: how the arguments fill the parameters, which candidate the language
//! selects, where the candidates of a call come from (members, extensions, scope levels, static imports) and what a call
//! returns.
use super::*;

/// How the arguments of a call fill the parameters of a candidate.
#[derive(Clone, Debug)]
pub(super) struct Fill {
    /// (argument, parameter type as declared)
    pub(super) pairs: Vec<(usize, T)>,
    pub(super) defaults: usize,
    pub(super) expanded: bool,
}

pub(super) fn unwrap_arg(mut n: Node) -> Node {
    loop {
        let inner = match n.kind() {
            "parenthesized_expression" | "annotated_lambda" => named_children(n).into_iter().last(),
            "prefix_expression" if kid(n, "label").is_some() => named_children(n).into_iter().last(),
            _ => None,
        };
        match inner {
            Some(i) => n = i,
            None => return n,
        }
    }
}

/// The value node of an argument (literals such as Kotlin's `null` are anonymous nodes).
pub(super) fn last_value(n: Node) -> Option<Node> {
    all(n).into_iter().rev().find(|c| !c.is_extra())
}

/// The value of an integer literal.
pub(super) fn integer(f: Family, text: &str) -> Option<i128> {
    let t: String = text.chars().filter(|c| *c != '_').collect::<String>().to_ascii_lowercase();
    let hex = t.starts_with("0x");
    let t = if f == Family::CSharp || f == Family::Kotlin { t.trim_end_matches(['l', 'u']) } else { t.trim_end_matches('l') };
    if hex {
        return i128::from_str_radix(&t[2..], 16).ok();
    }
    if let Some(b) = t.strip_prefix("0b") {
        return i128::from_str_radix(b, 2).ok();
    }
    if f == Family::Java && t.len() > 1 && t.starts_with('0') {
        return i128::from_str_radix(&t[1..], 8).ok();
    }
    t.parse().ok()
}

/// Ends the key of a type parameter an argument fixed.
const EXACT: char = '!';

pub(super) const NOTHING: &str = "#nothing";

impl World {
    // --- calls ---------------------------------------------------------------------------------------------------

    pub(super) fn arguments<'t>(&self, file: &File, list: Node<'t>) -> Vec<Arg<'t>> {
        let mut out = Vec::new();
        for a in named_children(list) {
            if a.is_extra() {
                continue;
            }
            match a.kind() {
                "argument" => out.push(Arg { name: field(a, "name").map(|n| file.t(n).to_owned()), node: last_value(a), spread: false, trailing: false }),
                "value_argument" => {
                    let kids = all(a);
                    let name = kids.iter().any(|k| k.kind() == "=").then(|| kid(a, "simple_identifier").map(|n| file.t(n).to_owned())).flatten();
                    let value = last_value(a);
                    let spread = value.is_some_and(|v| v.kind() == "spread_expression") || kids.iter().any(|k| k.kind() == "*");
                    let node = if spread { value.and_then(|v| if v.kind() == "spread_expression" { named_children(v).into_iter().last() } else { Some(v) }) } else { value };
                    out.push(Arg { name, node, spread, trailing: false });
                }
                _ => out.push(Arg { name: None, node: Some(a), spread: false, trailing: false }),
            }
        }
        out
    }

    pub(super) fn call<'t>(&self, file: &File, n: Node<'t>) -> Option<Call<'t>> {
        let none = |name: &str| Call { recv: R::None, name: name.to_owned(), args: Vec::new(), targs: Vec::new() };
        match (file.f, n.kind()) {
            (Family::Java, "method_invocation") => {
                let mut c = none(file.t(field(n, "name")?));
                c.args = self.arguments(file, field(n, "arguments")?);
                c.targs = field(n, "type_arguments").map(named_children).unwrap_or_default();
                if all(n).iter().any(|k| k.kind() == "super") {
                    c.recv = R::Super(field(n, "object").filter(|o| o.kind() != "super"));
                } else if let Some(o) = field(n, "object") {
                    c.recv = R::Expr(o, false);
                }
                Some(c)
            }
            (_, "object_creation_expression") => {
                let ty = field(n, "type")?;
                let mut c = none("");
                c.args = field(n, "arguments").map(|l| self.arguments(file, l)).unwrap_or_default();
                c.recv = R::New(Some(ty));
                Some(c)
            }
            (_, "implicit_object_creation_expression") => {
                let mut c = none("");
                c.args = kid(n, "argument_list").map(|l| self.arguments(file, l)).unwrap_or_default();
                c.recv = R::New(None);
                Some(c)
            }
            (_, "explicit_constructor_invocation") => {
                let mut c = none("");
                c.args = self.arguments(file, field(n, "arguments")?);
                c.recv = R::Deleg(field(n, "constructor")?.kind() == "super");
                Some(c)
            }
            (_, "constructor_initializer") => {
                let mut c = none("");
                c.args = kid(n, "argument_list").map(|l| self.arguments(file, l)).unwrap_or_default();
                c.recv = R::Deleg(all(n).iter().any(|k| k.kind() == "base"));
                Some(c)
            }
            (_, "constructor_delegation_call") => {
                let mut c = none("");
                c.args = kid(n, "value_arguments").map(|l| self.arguments(file, l)).unwrap_or_default();
                c.recv = R::Deleg(all(n).iter().any(|k| k.kind() == "super"));
                Some(c)
            }
            (_, "enum_entry") => {
                let mut c = none("");
                c.args = kid(n, "value_arguments").map(|l| self.arguments(file, l)).unwrap_or_default();
                c.recv = R::Deleg(false);
                Some(c)
            }
            (_, "constructor_invocation") => {
                let mut c = none("");
                c.args = kid(n, "value_arguments").map(|l| self.arguments(file, l)).unwrap_or_default();
                c.recv = R::Base(kid(n, "user_type")?);
                Some(c)
            }
            (Family::CSharp, "invocation_expression") => {
                let function = field(n, "function")?;
                let args = self.arguments(file, field(n, "arguments")?);
                let simple = |g: Node<'t>| -> (String, Vec<Node<'t>>) {
                    if g.kind() == "generic_name" {
                        (kid(g, "identifier").map(|i| file.t(i).to_owned()).unwrap_or_default(), kid(g, "type_argument_list").map(named_children).unwrap_or_default())
                    } else {
                        (file.t(g).to_owned(), Vec::new())
                    }
                };
                let (recv, (name, targs)) = match function.kind() {
                    "identifier" | "generic_name" => (R::None, simple(function)),
                    "member_access_expression" => {
                        let e = field(function, "expression")?;
                        let recv = if e.kind() == "base" || file.t(e) == "base" { R::Super(None) } else { R::Expr(e, false) };
                        (recv, simple(field(function, "name")?))
                    }
                    "conditional_access_expression" => {
                        let binding = kid(function, "member_binding_expression")?;
                        (R::Expr(field(function, "condition")?, true), simple(field(binding, "name")?))
                    }
                    _ => (R::Expr(function, false), (String::new(), Vec::new())),
                };
                Some(Call { recv, name, args, targs })
            }
            (_, "infix_expression") => {
                let kids: Vec<Node> = all(n).into_iter().filter(|k| !k.is_extra()).collect();
                let at = kids.iter().position(|k| k.kind() == "simple_identifier" && k.id() != kids[0].id())?;
                let mut c = none(file.t(kids[at]));
                c.recv = R::Expr(kids[0], false);
                c.args = vec![Arg { name: None, node: kids.last().copied(), spread: false, trailing: false }];
                Some(c)
            }
            (Family::Kotlin, "call_expression") => {
                let kids = named_children(n);
                let mut callee = *kids.first()?;
                let suffix = kids.get(1).copied().filter(|s| s.kind() == "call_suffix")?;
                let mut suffixes = vec![suffix];
                let only_lambda = |s: Node| named_children(s).iter().all(|c| c.kind() == "annotated_lambda");
                if callee.kind() == "call_expression" && only_lambda(suffix) {
                    let inner = named_children(callee);
                    if let Some(s) = inner.get(1).filter(|s| s.kind() == "call_suffix" && kid(**s, "annotated_lambda").is_none()) {
                        suffixes.insert(0, *s);
                        callee = inner[0];
                    }
                }
                let mut c = none("");
                for s in suffixes {
                    for part in named_children(s) {
                        match part.kind() {
                            "value_arguments" => c.args.extend(self.arguments(file, part)),
                            "annotated_lambda" => c.args.push(Arg { name: None, node: Some(unwrap_arg(part)), spread: false, trailing: true }),
                            "type_arguments" => c.targs = named_children(part),
                            _ => {}
                        }
                    }
                }
                match callee.kind() {
                    "simple_identifier" => c.name = file.t(callee).to_owned(),
                    "navigation_expression" => {
                        let parts = named_children(callee);
                        let sfx = *parts.get(1)?;
                        c.name = file.t(kid(sfx, "simple_identifier")?).to_owned();
                        c.recv = if parts[0].kind() == "super_expression" { R::Super(named_children(parts[0]).into_iter().find(|k| KT_TYPES.contains(&k.kind()))) } else { R::Expr(parts[0], file.t(sfx).trim_start().starts_with("?.")) };
                    }
                    _ => c.recv = R::Expr(callee, false),
                }
                Some(c)
            }
            _ => None,
        }
    }

    pub(super) fn fills(&self, f: Family, sig: &Sig, args: &[Arg]) -> Vec<Fill> {
        let ps = &sig.params;
        let element = |t: &T| match t {
            T::Cls(_, a) | T::Ext(_, a) if a.len() == 1 => read(a[0].clone()),
            _ => T::Unknown,
        };
        // Kotlin: an array given whole may hold a subtype
        let spread = |t: &T| match t {
            T::Cls(k, of) if of.len() == 1 => T::Cls(*k, vec![marker(OUT, of.clone())]),
            t => t.clone(),
        };
        let one = |expand: bool| -> Option<Fill> {
            let mut pairs = Vec::new();
            let mut filled = vec![false; ps.len()];
            let mut p = 0;
            for (i, a) in args.iter().enumerate() {
                if let Some(name) = &a.name {
                    let k = ps.iter().position(|x| x.name == *name)?;
                    if filled[k] {
                        return None;
                    }
                    filled[k] = true;
                    pairs.push((i, if ps[k].vararg && f == Family::Kotlin { spread(&ps[k].ty) } else { ps[k].ty.clone() }));
                    continue;
                }
                if a.trailing {
                    let k = ps.len().checked_sub(1)?;
                    if filled[k] && !ps[k].vararg {
                        return None;
                    }
                    filled[k] = true;
                    pairs.push((i, if ps[k].vararg { element(&ps[k].ty) } else { ps[k].ty.clone() }));
                    continue;
                }
                while p < ps.len() && filled[p] && !(ps[p].vararg && expand) {
                    p += 1;
                }
                let k = p;
                let param = ps.get(k)?;
                if a.spread && !param.vararg {
                    return None;
                }
                filled[k] = true;
                if param.vararg && expand {
                    // C# and Java: the last parameter takes the rest; Kotlin: every following positional argument
                    pairs.push((i, if a.spread { spread(&param.ty) } else { element(&param.ty) }));
                } else {
                    pairs.push((i, param.ty.clone()));
                    p += 1;
                }
            }
            let mut defaults = 0;
            for (k, x) in ps.iter().enumerate() {
                if !filled[k] {
                    if x.default {
                        defaults += 1;
                    } else if !(x.vararg && expand) {
                        return None;
                    }
                }
            }
            Some(Fill { pairs, defaults, expanded: expand })
        };
        let vararg = ps.iter().any(|p| p.vararg);
        match (vararg, f) {
            (false, _) => one(false).into_iter().collect(),
            (true, Family::Kotlin) => one(true).into_iter().collect(),
            (true, _) => one(false).into_iter().chain(one(true)).collect(),
        }
    }

    /// `T::m`, `::f` (not `T::class`).
    pub(super) fn is_reference(&self, file: &File, n: Node) -> bool {
        match n.kind() {
            "method_reference" => true,
            "callable_reference" => !file.t(n).ends_with("class"),
            "navigation_expression" => named_children(n).get(1).is_some_and(|s| file.t(*s).trim_start().starts_with("::") && kid(*s, "simple_identifier").is_some()),
            _ => false,
        }
    }

    pub(super) fn is_lambda(n: Node) -> bool {
        LAMBDAS.contains(&n.kind())
    }

    /// The parameters a lambda declares: names and written types; None: an implicit `it`.
    pub(super) fn lambda_params<'t>(&self, file: &File, l: Node<'t>) -> Option<Vec<(Option<String>, Option<Node<'t>>, Node<'t>)>> {
        let mut out = Vec::new();
        match (file.f, l.kind()) {
            (Family::Kotlin, "lambda_literal") => {
                let ps = kid(l, "lambda_parameters");
                if ps.is_none() && !all(l).iter().any(|k| k.kind() == "->") {
                    return None;
                }
                for p in ps.map(named_children).unwrap_or_default() {
                    let name = (p.kind() == "variable_declaration").then(|| kid(p, "simple_identifier").map(|n| file.t(n).to_owned())).flatten();
                    let ty = (p.kind() == "variable_declaration").then(|| named_children(p).into_iter().find(|k| KT_TYPES.contains(&k.kind()))).flatten();
                    out.push((name, ty, p));
                }
            }
            (Family::Kotlin, _) => {
                for p in kid(l, "function_value_parameters").map(named_children).unwrap_or_default().into_iter().filter(|p| p.kind() == "parameter") {
                    out.push((kid(p, "simple_identifier").map(|n| file.t(n).to_owned()), named_children(p).into_iter().find(|k| KT_TYPES.contains(&k.kind())), p));
                }
            }
            _ => {
                let Some(list) = field(l, "parameters").or_else(|| kid(l, "parameter_list")) else { return Some(out) };
                if matches!(list.kind(), "identifier" | "implicit_parameter") {
                    return Some(vec![(Some(file.t(list).to_owned()), None, list)]);
                }
                for p in named_children(list) {
                    match p.kind() {
                        "identifier" => out.push((Some(file.t(p).to_owned()), None, p)),
                        "parameter" | "formal_parameter" => out.push((field(p, "name").map(|n| file.t(n).to_owned()), field(p, "type"), p)),
                        "spread_parameter" => out.push((None, None, p)),
                        _ => {}
                    }
                }
            }
        }
        Some(out)
    }

    pub(super) fn fit_arg(&self, file: &File, a: &Arg, p: &T, loose: bool) -> Fit {
        let Some(n) = a.node.map(unwrap_arg) else { return Fit::Maybe };
        let f = file.f;
        let kind = n.kind();
        if Self::is_lambda(n) || self.is_reference(file, n) {
            let p = p.clone().bare();
            if matches!(p, T::Unknown) || matches!(p, T::Var(_)) || self.top(&p) {
                return if f == Family::Kotlin || matches!(p, T::Unknown) { Fit::Maybe } else { Fit::No };
            }
            let Some((recv, ps, _)) = self.function(&p) else {
                return match &p {
                    // C#: a type of the platform that is no delegate
                    T::Ext(n, _) if f == Family::CSharp && !n.contains("Expression") && members::extends(f, n, "MulticastDelegate") == Some(false) => Fit::No,
                    T::Ext(n, _) if numeric(n).is_none() && !matches!(n.as_str(), "bool" | "boolean") => Fit::Maybe,
                    T::Cls(i, _) if self.ty(*i).name == "Delegate" || self.ty(*i).name == "Expression" => Fit::Maybe,
                    _ => Fit::No,
                };
            };
            if !Self::is_lambda(n) {
                // a method reference takes as many arguments as one of the methods it names
                return match self.reference_counts(file, n) {
                    Some(counts) if !counts.contains(&(ps.len() + usize::from(recv.is_some()))) => Fit::No,
                    _ => Fit::Maybe,
                };
            }
            let count = ps.len() + usize::from(recv.is_some() && kind == "anonymous_function");
            return match self.lambda_params(file, n) {
                None if f == Family::Kotlin => if ps.len() <= 1 { Fit::Yes } else { Fit::No },
                None => Fit::Maybe,
                Some(given) if kind == "anonymous_method_expression" && given.is_empty() => Fit::Yes,
                Some(given) => {
                    if given.len() != count {
                        return Fit::No;
                    }
                    let clash = given.iter().zip(&ps).any(|((_, ty, _), p)| ty.is_some_and(|t| self.fit(f, p, &self.type_node(file, t), true) == Fit::No));
                    if clash || f != Family::Kotlin && !self.lambda_converts(file, n, &p) { Fit::No } else { Fit::Yes }
                }
            };
        }
        match kind {
            // Kotlin: the place gives its type to every branch
            "if_expression" | "when_expression" | "elvis_expression" if f == Family::Kotlin => {
                let branches: Vec<Node> = match kind {
                    "if_expression" if all(n).iter().any(|k| k.kind() == "else") => named_children(n).into_iter().filter(|k| k.kind() == "control_structure_body").collect(),
                    "when_expression" => named_children(n).into_iter().filter(|k| k.kind() == "when_entry").filter_map(|e| kid(e, "control_structure_body")).collect(),
                    "elvis_expression" => all(n).into_iter().filter(|k| !k.is_extra() && k.kind() != "?:").collect(),
                    _ => Vec::new(),
                };
                if branches.len() > 1 {
                    return worst(branches.iter().enumerate().map(|(i, b)| {
                        // the value of a block is its last expression
                        let mut value = *b;
                        while matches!(value.kind(), "control_structure_body" | "statements") {
                            let inner: Vec<Node> = all(value).into_iter().filter(|k| !k.is_extra() && !matches!(k.kind(), "{" | "}" | ";")).collect();
                            match inner.last() {
                                Some(k) => value = *k,
                                None => return Fit::Maybe,
                            }
                        }
                        let t = self.ex(file, value);
                        if self.nothing(&t) {
                            return Fit::Yes;
                        }
                        if kind == "elvis_expression" && i == 0 {
                            return self.fit(f, &t.bare(), p, loose);
                        }
                        self.fit_arg(file, &Arg { name: None, node: Some(value), spread: false, trailing: false }, p, loose)
                    }));
                }
            }
            "implicit_object_creation_expression" => {
                return match p.clone().bare() {
                    T::Ext(n, _) if numeric(&n).is_some() || n == "bool" => Fit::No,
                    T::Cls(i, _) if self.ty(i).name == "String" || self.cls(i).kind == "interface" => Fit::No,
                    T::Fun(..) => Fit::No,
                    _ => Fit::Maybe,
                }
            }
            "collection_expression" => {
                let fit = match p.clone().bare() {
                    T::Var(_) => Fit::No,
                    T::Cls(i, _) if self.ty(i).lib => if matches!(self.ty(i).name.as_str(), "String" | "Object") || self.element(f, p) == T::Unknown { Fit::No } else { Fit::Yes },
                    T::Ext(n, _) if numeric(&n).is_some() || n == "bool" => Fit::No,
                    T::Cls(i, _) if matches!(self.cls(i).kind, "enum") => Fit::No,
                    // a type of the repository is a collection when it can be enumerated
                    T::Cls(i, _) if self.element(f, p) == T::Unknown && self.up(i, &[]).0.iter().all(|(j, _, _)| self.supers(*j).ext.is_empty()) => Fit::No,
                    T::Fun(..) => Fit::No,
                    _ => Fit::Maybe,
                };
                // every element converts to the element type
                let of = self.element(f, p);
                if fit == Fit::Yes && !named_children(n).into_iter().all(|e| match self.spread(file, e) {
                    Some(t) => self.fit(f, &t, &of, true) != Fit::No,
                    None => self.fit_arg(file, &Arg { name: None, node: Some(e), spread: false, trailing: false }, &of, true) != Fit::No,
                }) {
                    return Fit::No;
                }
                return fit;
            }
            "identifier" | "member_access_expression" if f == Family::CSharp && self.method_group(file, n) => {
                let p = p.clone().bare();
                if let Some(fit) = self.group_fit(file, n, &p) {
                    return fit;
                }
                return if matches!(p, T::Fun(..) | T::Unknown) || matches!(&p, T::Ext(n, _) if numeric(n).is_none() && n != "bool") || matches!(&p, T::Cls(i, _) if self.ty(*i).name == "Delegate" || self.cls(*i).kind == "delegate") { Fit::Maybe } else { Fit::No };
            }
            "default_expression" if field(n, "type").is_none() => return Fit::Maybe,
            "declaration_expression" if field(n, "type").is_none_or(|t| t.kind() == "implicit_type") => return Fit::Maybe,
            _ => {}
        }
        let given = self.ex(file, n);
        match self.fit(f, &given, p, loose) {
            Fit::No if f != Family::Java => self.constant_fit(file, n, &given, p),
            fit => fit,
        }
    }

    /// (C# 10.8): whether a delegate type takes one of the methods a name used as a value may mean; None when `p`
    /// is no delegate, or the methods are not known.
    fn group_fit(&self, file: &File, n: Node, p: &T) -> Option<Fit> {
        let (_, ps, r) = self.function(p)?;
        let cands = self.group(file, n)?;
        if cands.is_empty() {
            return None;
        }
        let mut out = Fit::No;
        for c in cands.iter().filter(|c| self.accessible(file, n, c)) {
            let mut open = c.sub.clone();
            open.extend(c.sig.keys.iter().filter(|k| !c.sub.iter().any(|(x, _)| x == *k)).map(|k| (k.clone(), T::Var(format!("{LOOSE}{k}")))));
            if c.sig.params.len() != ps.len() {
                continue;
            }
            let taken = ps.iter().zip(&c.sig.params).map(|(g, q)| self.fit(file.f, g, &subst(&q.ty, &open), false));
            let given = subst(&c.sig.ret, &open);
            let result = if is_marker(&r, "void") { Fit::Yes } else { self.fit(file.f, &given, &r, false) };
            match worst(taken.chain([result])) {
                Fit::Yes => return Some(Fit::Yes),
                Fit::Maybe => out = Fit::Maybe,
                Fit::No => {}
            }
        }
        Some(out)
    }

    /// C#: what each value of `.. e` in a collection expression is; None for another element.
    fn spread(&self, file: &File, e: Node) -> Option<T> {
        file.t(e).starts_with("..").then(|| named_children(e).into_iter().last().map_or(T::Unknown, |x| self.element(file.f, &self.ex(file, unwrap_arg(x)))))
    }

    /// Java: how many arguments the functional forms of `x::m`, `T::m`, `T::new` take; None when it is not known.
    fn reference_counts(&self, file: &File, n: Node) -> Option<Vec<usize>> {
        if file.f != Family::Java || n.kind() != "method_reference" {
            return None;
        }
        let kids = named_children(n);
        let (first, last) = (kids.first()?, kids.last()?);
        let made = file.t(n).trim_end().ends_with("new");
        let written = self.ex(file, *first);
        let (owner, of_type) = match &written {
            T::Static(i) => (self.this_of(*i), true),
            T::Cls(..) => (written.clone(), false),
            _ => return None,
        };
        let T::Cls(i, _) = &owner else { return None };
        if made || first.id() == last.id() {
            return None;
        }
        let name = file.t(*last);
        let found = self.members(&owner, name);
        if found.is_empty() || self.unseen(*i, name) || self.up(*i, &[]).1 || found.iter().any(|c| c.sig.params.iter().any(|p| p.vararg)) {
            return None;
        }
        Some(found.iter().flat_map(|c| {
            let k = c.sig.params.len();
            if of_type && !c.sig.is_static { vec![k + 1] } else { vec![k] }
        }).collect())
    }

    /// A constant takes the integer type of its place: C# 10.2.11 (the constant expressions of type `int` and `long` that are
    /// in range, and the literal 0 for an enumeration), Kotlin's integer literals.
    fn constant_fit(&self, file: &File, n: Node, given: &T, p: &T) -> Fit {
        let place = p.clone().bare();
        let to = self.name_of(&place);
        let of = self.name_of(given);
        if file.f == Family::Kotlin {
            let integer = |t: &T| matches!(t, T::Cls(i, _) if self.ty(*i).lib) && matches!(self.name_of(t).as_str(), "Int" | "Long" | "Short" | "Byte");
            if !integer(given) || of != "Int" {
                return Fit::No;
            }
            if !integer(&place) {
                // `Comparable<Long>` takes the literal as a `Long`
                let as_type = |t: &str| self.fit(Family::Kotlin, &self.std(Family::Kotlin, t), p, true) == Fit::Yes && self.constant_fit(file, n, given, &self.std(Family::Kotlin, t)) == Fit::Yes;
                return if matches!(n.kind(), "integer_literal" | "hex_literal" | "bin_literal" | "prefix_expression" | "additive_expression" | "multiplicative_expression") && ["Long", "Short", "Byte"].into_iter().any(as_type) { Fit::Yes } else { Fit::No };
            }
            let (low, high) = range_of(match to.as_str() {
                "Byte" => "sbyte",
                "Short" => "short",
                "Int" => "int",
                _ => "long",
            }).unwrap_or_default();
            let literal = |n: Node| matches!(n.kind(), "integer_literal" | "hex_literal" | "bin_literal");
            let signed = n.kind() == "prefix_expression" && file.t(n).starts_with(['-', '+']) && named_children(n).last().is_some_and(|k| literal(unwrap_arg(*k)));
            return match self.constant(file, n) {
                Some(Some(v)) if literal(n) || signed => if low <= v && v <= high { Fit::Yes } else { Fit::No },
                // an expression of literals: `Int`, or `Long`
                Some(v) if matches!(n.kind(), "additive_expression" | "multiplicative_expression" | "prefix_expression") => match (to.as_str(), v) {
                    ("Long", Some(_)) => Fit::Yes,
                    ("Long", None) => Fit::Maybe,
                    _ => Fit::No,
                },
                _ => Fit::No,
            };
        }
        let value = self.constant(file, n);
        if matches!(&place, T::Cls(i, _) if self.cls(*i).kind == "enum") {
            return match value {
                Some(Some(0)) if of == "int" => Fit::Yes,
                Some(None) if of == "int" => Fit::Maybe,
                _ => Fit::No,
            };
        }
        let Some((low, high)) = range_of(&to).filter(|_| to != "char" && (of == "int" && to != "long" || of == "long" && to == "ulong")) else { return Fit::No };
        match value {
            None => Fit::No,
            Some(None) => Fit::Maybe,
            Some(Some(v)) => if low <= v && v <= high { Fit::Yes } else { Fit::No },
        }
    }

    /// The value of a constant integer expression: None when it is not constant, Some(None) when that is not known here.
    pub(super) fn constant(&self, file: &File, n: Node) -> Option<Option<i128>> {
        self.guard(10, n.id(), Some(None), || self.constant_inner(file, n))
    }

    fn constant_inner(&self, file: &File, n: Node) -> Option<Option<i128>> {
        let f = file.f;
        match n.kind() {
            "integer_literal" | "decimal_integer_literal" | "hex_integer_literal" | "octal_integer_literal" | "binary_integer_literal" | "hex_literal" | "bin_literal" | "long_literal" => Some(integer(f, file.t(n))),
            "character_literal" => {
                let mut c = file.t(n).trim_matches('\'').chars();
                Some(match (c.next(), c.next()) {
                    (Some(c), None) => Some(c as i128),
                    _ => None,
                })
            }
            "parenthesized_expression" | "checked_expression" => self.constant(file, named_children(n).into_iter().next()?),
            "unary_expression" | "prefix_unary_expression" | "prefix_expression" => {
                let v = self.constant(file, named_children(n).into_iter().last()?)?;
                match file.t(n).chars().next()? {
                    '-' if !file.t(n).starts_with("--") => Some(v.map(|v| -v)),
                    '+' if !file.t(n).starts_with("++") => Some(v),
                    '~' => Some(v.map(|v| !v)),
                    _ => None,
                }
            }
            "binary_expression" | "additive_expression" | "multiplicative_expression" => {
                let parts: Vec<Node> = all(n).into_iter().filter(|k| !k.is_extra()).collect();
                let [a, op, b] = parts.as_slice() else { return None };
                let (a, b) = (self.constant(file, *a)?, self.constant(file, *b)?);
                let (Some(a), Some(b)) = (a, b) else { return Some(None) };
                Some(match file.t(*op) {
                    "+" => a.checked_add(b),
                    "-" => a.checked_sub(b),
                    "*" => a.checked_mul(b),
                    "/" => a.checked_div(b),
                    "%" => a.checked_rem(b),
                    "&" => Some(a & b),
                    "|" => Some(a | b),
                    "^" => Some(a ^ b),
                    "<<" if (0..32).contains(&b) => a.checked_mul(1 << b),
                    ">>" if (0..64).contains(&b) => Some(a >> b),
                    _ => return None,
                })
            }
            // constant only with a constant condition
            "conditional_expression" | "ternary_expression" if !field(n, "condition").is_some_and(|c| matches!(unwrap_arg(c).kind(), "true" | "false" | "boolean_literal")) => None,
            "conditional_expression" | "ternary_expression" => {
                self.constant(file, field(n, "consequence")?)?;
                self.constant(file, field(n, "alternative")?)?;
                Some(None)
            }
            "cast_expression" => {
                let to = self.name_of(&self.type_node(file, field(n, "type")?));
                let (low, high) = range_of(if f == Family::Java && to == "byte" { "sbyte" } else { &to })?;
                Some(self.constant(file, field(n, "value")?)?.filter(|v| low <= *v && *v <= high))
            }
            "identifier" if f != Family::Kotlin => self.constant_name(file, n),
            "field_access" | "member_access_expression" => {
                let (e, m) = (field(n, "object").or_else(|| field(n, "expression"))?, field(n, "field").or_else(|| field(n, "name"))?);
                match self.ex(file, e) {
                    T::Static(i) => self.constant_field(i, file.t(m)),
                    // a constant of a type declared nowhere here
                    T::Unknown => Some(None),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The constant a simple name stands for: the nearest variable of that name, when it is a constant.
    fn constant_name(&self, file: &File, n: Node) -> Option<Option<i128>> {
        let name = file.t(n);
        let mut child = n;
        while let Some(x) = child.parent() {
            if TYPE_KINDS.contains(&x.kind()) || anonymous_class(x) && child.kind() == "class_body" {
                let i = self.type_of_decl(file, x)?;
                if self.member_field(&self.this_of(i), name).is_some() {
                    return self.constant_field(i, name);
                }
                child = x;
                continue;
            }
            if self.binder(file, x, child, name, n, &mut Vec::new()).is_some() {
                return None;
            }
            for s in named_children(x).into_iter().take_while(|s| s.id() != child.id()) {
                let (list, constant) = match s.kind() {
                    "local_variable_declaration" => (Some(s), kid(s, "modifiers").is_some_and(|m| file.t(m).contains("final"))),
                    "local_declaration_statement" => (kid(s, "variable_declaration"), named_children(s).iter().any(|k| k.kind() == "modifier" && file.t(*k) == "const") || file.t(s).starts_with("const ")),
                    _ => continue,
                };
                let found = list.map(named_children).unwrap_or_default().into_iter().find(|d| d.kind() == "variable_declarator" && field(*d, "name").is_some_and(|m| file.t(m) == name));
                if let Some(d) = found {
                    let value = field(d, "value").or_else(|| last_value(d)).filter(|v| field(d, "name").is_none_or(|m| m.id() != v.id()));
                    return if constant { self.constant(file, value?) } else { None };
                }
            }
            child = x;
        }
        Some(None)
    }

    fn constant_field(&self, i: usize, name: &str) -> Option<Option<i128>> {
        let (j, _, _) = self.up(i, &[]).0.into_iter().find(|(j, _, _)| self.cls(*j).fields.contains_key(name))?;
        let c = self.cls(j);
        let [fd] = c.fields.get(name)?.as_slice() else { return Some(None) };
        let (s, e) = fd.fixed?;
        let file = self.file(&fd.path)?;
        let n = file.root().descendant_for_byte_range(s, e)?;
        self.constant(&file, n)
    }

    /// C#: the name of a method used as a value.
    pub(super) fn method_group(&self, file: &File, n: Node) -> bool {
        if self.ex(file, n).known() {
            return false;
        }
        match n.kind() {
            "member_access_expression" => {
                let (Some(e), Some(m)) = (field(n, "expression"), field(n, "name")) else { return false };
                let owner = match self.ex(file, e) {
                    T::Static(i) => self.this_of(i),
                    t => t.bare(),
                };
                self.member_field(&owner, file.t(m)).is_none() && !self.members(&owner, file.t(m)).is_empty()
            }
            _ => {
                let mut from = n;
                loop {
                    match self.bind(file, file.t(n), from) {
                        Bind::Local(_) => return true,
                        Bind::Class(x) => {
                            let Some(i) = self.type_of_decl(file, x) else { return false };
                            let t = self.this_of(i);
                            if self.member_field(&t, file.t(n)).is_some() {
                                return false;
                            }
                            if !self.members(&t, file.t(n)).is_empty() {
                                return true;
                            }
                            from = x;
                        }
                        _ => return false,
                    }
                }
            }
        }
    }

    pub(super) fn unify(&self, f: Family, p: &T, a: &T, keys: &[String], out: &mut Sub) {
        self.infer(f, p, a, keys, out, false);
    }

    /// `exact`: the argument stands where the type does not vary (`List<T>`), so it gives the parameter its very type, whatever
    /// the other arguments are.
    fn infer(&self, f: Family, p: &T, a: &T, keys: &[String], out: &mut Sub, exact: bool) {
        match (p, a) {
            // Kotlin: `listOf(q, null)`
            (T::Var(k), T::Null) if f == Family::Kotlin && keys.contains(k) => match out.iter_mut().find(|(x, _)| x == k) {
                None => out.push((k.clone(), T::Null)),
                Some((_, had)) if had.known() && !matches!(had, T::Opt(_) | T::Null) => *had = T::Opt(Box::new(had.clone())),
                _ => {}
            },
            (_, T::Unknown | T::Null) | (T::Unknown, _) => {}
            (_, T::Ext(n, _)) if n == "void" => {}
            (_, T::Ext(n, _)) if n == FREE => {}
            // `? extends T`: what the argument gives; `? super T` only bounds the parameter
            (T::Ext(n, ps), a) if n == OUT => {
                if let Some(p) = ps.first() {
                    self.infer(f, p, &read(a.clone()), keys, out, false);
                }
            }
            (T::Ext(n, _), _) if n == IN || n == STAR => {}
            (T::Var(k), a) if keys.contains(k) => {
                // Java: a type parameter never stands for a primitive
                let boxed = match a {
                    T::Ext(n, _) if f == Family::Java => boxed(n).map(|b| self.std(f, b)),
                    _ => None,
                };
                let a = boxed.as_ref().unwrap_or(a);
                let mark = format!("{k}{EXACT}");
                let fixed = out.iter().any(|(x, _)| *x == mark);
                if a.known() && exact && !fixed && !is_marker(a, SOME) {
                    out.retain(|(x, _)| x != k);
                    out.push((k.clone(), a.clone()));
                    out.push((mark, T::Null));
                } else if a.known() && !fixed {
                    match out.iter_mut().find(|(x, _)| x == k) {
                        None => out.push((k.clone(), a.clone())),
                        Some((_, had @ T::Null)) => *had = if matches!(a, T::Opt(_)) { a.clone() } else { T::Opt(Box::new(a.clone())) },
                        Some((_, T::Opt(had))) if f == Family::Kotlin && self.fit(f, &a.clone().bare(), had, true) == Fit::Yes => {}
                        // two arguments for one parameter: the type both have, else unknown
                        Some((_, had)) if self.fit(f, a, had, true) == Fit::Yes => {}
                        Some((_, had)) if self.fit(f, had, a, true) == Fit::Yes => *had = a.clone(),
                        Some((_, had)) => *had = T::Unknown,
                    }
                }
            }
            (T::Opt(p), a) => self.infer(f, p, &a.clone().bare(), keys, out, false),
            (p, T::Opt(a)) => self.infer(f, p, a, keys, out, false),
            // Java: the elements of an array of primitives are no `T`
            (T::Cls(j, _), T::Cls(i, x)) if f == Family::Java && i == j && matches!(x.first(), Some(T::Ext(n, _)) if boxed(n).is_some()) => {}
            (T::Cls(j, ps), T::Cls(i, x)) => {
                if let Some(seen) = self.view(a, *j) {
                    let c = self.cls(*j);
                    let array = self.ty(*j).lib && self.ty(*j).name == "ArrayOf";
                    for (n, (p, a)) in ps.iter().zip(&seen).enumerate() {
                        // Java 5.1.10: `?` read through `? extends T` is the bound of the parameter it stands for
                        let any = f == Family::Java && is_marker(a, STAR) && is_marker(p, OUT);
                        let whole = any.then(|| c.keys.get(n).map(|k| self.bound(k)).filter(T::known).unwrap_or_else(|| self.std(f, "Object")));
                        let a = whole.as_ref().unwrap_or(a);
                        self.infer(f, p, a, keys, out, !array && c.variance.get(n).is_none_or(|v| v.is_empty()));
                    }
                } else if is_span(&self.ty(*j).name) && ps.len() == 1 && x.len() == 1 && matches!(self.ty(*i).name.as_str(), "ArrayOf" | "Span") {
                    self.infer(f, &ps[0], &x[0], keys, out, false);
                }
            }
            (T::Cls(..), T::Var(k)) => {
                let bound = self.bound(k);
                if bound.known() && !matches!(bound, T::Var(_)) {
                    self.infer(f, p, &bound, keys, out, false);
                }
            }
            (T::Ext(n, ps), T::Ext(m, x)) if n == m => {
                for (p, a) in ps.iter().zip(x) {
                    self.infer(f, p, a, keys, out, false);
                }
            }
            (T::Fun(_, ps, r), T::Fun(_, x, y)) => {
                for (p, a) in ps.iter().zip(x) {
                    self.infer(f, p, a, keys, out, false);
                }
                self.infer(f, r, y, keys, out, false);
            }
            (T::Tup(ps, _), T::Tup(x, _)) => {
                for (p, a) in ps.iter().zip(x) {
                    self.infer(f, p, a, keys, out, false);
                }
            }
            _ => {}
        }
    }

    /// The type parameters a candidate leaves to the call: its own, and those of the class for a constructor.
    pub(super) fn open_keys(&self, c: &Cand) -> Vec<String> {
        let mut keys = c.sig.keys.clone();
        if let What::Ctor(i, _) = c.what {
            keys.extend(self.cls(i).keys.iter().cloned());
        }
        keys.retain(|k| !c.sub.iter().any(|(x, _)| x == k));
        keys
    }

    /// C#: whether an argument may give the type parameter `k` its type.
    fn can_infer(&self, file: &File, args: &[Arg], fill: &Fill, k: &String) -> bool {
        let key = std::slice::from_ref(k);
        fill.pairs.iter().filter(|(_, p)| mentions(p, key)).any(|(i, p)| {
            let Some(n) = args.get(*i).and_then(|a| a.node).map(unwrap_arg) else { return true };
            if matches!(self.ex(file, n), T::Null) || matches!(n.kind(), "null_literal" | "implicit_object_creation_expression") || n.kind() == "default_expression" && field(n, "type").is_none() {
                return false;
            }
            let Some((_, ps, r)) = Self::is_lambda(n).then(|| self.function(p)).flatten() else { return true };
            let written = self.lambda_params(file, n).is_some_and(|l| l.iter().any(|(_, t, _)| t.is_some()));
            let body = field(n, "body").or_else(|| kid(n, "block"));
            // `null`, `default` and `new()` have no type of their own
            let typed = |e: Node| !matches!(e.kind(), "throw_expression" | "null_literal" | "implicit_object_creation_expression") && (e.kind() != "default_expression" || field(e, "type").is_some());
            let value = body.is_some_and(|b| if b.kind() == "block" { self.returns(b).iter().any(|r| named_children(*r).first().is_some_and(|e| typed(*e))) } else { typed(b) });
            mentions(&r, key) && value || written && ps.iter().any(|p| mentions(p, key))
        })
    }

    /// The candidate a call selects; None when none is applicable. `recv`: the receiver of extension candidates.
    pub(super) fn choose(&self, file: &File, at: Node, cands: Vec<Cand>, args: &[Arg], targs: &[T], recv: Option<&T>) -> Option<(Hit, bool)> {
        struct Way {
            c: usize,
            fill: Fill,
            sub: Sub,
            types: Vec<(usize, T)>,
            /// The parameter types with the type parameters of the method standing for themselves, and left open.
            rigid: Vec<T>,
            free: Vec<T>,
            strict: Vec<Fit>,
            loose: Vec<Fit>,
        }
        const RECV: usize = usize::MAX;
        let cands = if file.f == Family::Kotlin && cands.len() > 1 { self.one_platform(file, cands) } else { cands };
        let raw = file.f == Family::Java && at.kind() == "object_creation_expression" && field(at, "type").is_some_and(|t| !file.t(t).contains('<'));
        let f = file.f;
        let mut ways: Vec<Way> = Vec::new();
        for (ci, c) in cands.iter().enumerate() {
            if !self.accessible(file, at, c) {
                continue;
            }
            if !targs.is_empty() && matches!(c.what, What::Fun(_)) && c.sig.keys.len() != targs.len() {
                continue;
            }
            for mut fill in self.fills(f, &c.sig, args) {
                let mut sub = c.sub.clone();
                sub.extend(c.sig.keys.iter().cloned().zip(targs.iter().cloned()));
                let probe = Cand { sub: sub.clone(), ..c.clone() };
                let keys = self.open_keys(&probe);
                if let (Some(r), Some(p)) = (recv, &c.sig.recv) {
                    fill.pairs.insert(0, (RECV, p.clone()));
                    self.unify(f, p, r, &keys, &mut sub);
                }
                for (i, p) in &fill.pairs {
                    if *i != RECV && !keys.is_empty() {
                        if let Some(n) = args[*i].node.map(unwrap_arg).filter(|n| n.kind() == "collection_expression") {
                            // C# 12.6.3.2: each element gives its type to the element type
                            let of = self.element(f, &subst(p, &c.sub));
                            for e in named_children(n) {
                                self.unify(f, &of, &self.spread(file, e).unwrap_or_else(|| self.ex(file, e)), &keys, &mut sub);
                            }
                            continue;
                        }
                        if let Some(n) = args[*i].node.map(unwrap_arg).filter(|n| !Self::is_lambda(*n) && n.kind() != "implicit_object_creation_expression") {
                            self.unify(f, &subst(p, &c.sub), &self.ex(file, n), &keys, &mut sub);
                        }
                    }
                }
                sub.retain(|(k, t)| *t != T::Null && !k.ends_with(EXACT));
                // C# 12.6.3: a method whose type parameters the arguments cannot give is not applicable
                if f == Family::CSharp && targs.is_empty() && matches!(c.what, What::Fun(_)) && c.sig.keys.iter().any(|k| !sub.iter().any(|(x, _)| x == k) && !self.can_infer(file, args, &fill, k)) {
                    continue;
                }
                // an inferred type outside the bound of its parameter (C# since 7.3)
                let outside = |k: &String, t: &T| {
                    t.known() && self.bounds_of(k).iter().any(|bound| bound.known() && !matches!(bound, T::Var(_)) && self.fit(f, t, &strip_args(bound), true) == Fit::No)
                };
                if keys.iter().any(|k| sub.iter().any(|(x, t)| x == k && outside(k, t))) {
                    continue;
                }
                // each argument of a parameter `T` meets its bound, also when the arguments differ
                if fill.pairs.iter().any(|(i, p)| *i != RECV && matches!(p, T::Var(k) if keys.contains(k) && args[*i].node.map(unwrap_arg).is_some_and(|n| !Self::is_lambda(n) && !self.is_reference(file, n) && {
                    let t = self.ex(file, n);
                    !matches!(t, T::Null | T::Opt(_)) && outside(k, &t)
                }))) {
                    continue;
                }
                // C#: a span cannot be a type argument
                let span = |t: &T| matches!(t, T::Cls(i, _) if self.ty(*i).lib && is_span(&self.ty(*i).name));
                if f == Family::CSharp && c.sig.keys.iter().any(|k| sub.iter().any(|(x, t)| x == k && span(t))) {
                    continue;
                }
                // the parameters nothing decides yet take any type within their bounds
                let mut open = sub.clone();
                open.extend(keys.iter().filter(|k| !sub.iter().any(|(x, _)| x == *k)).map(|k| (k.clone(), T::Var(format!("{LOOSE}{k}")))));
                let mut types: Vec<(usize, T)> = fill.pairs.iter().map(|(i, p)| (*i, subst(p, &open))).collect();
                // JLS 4.8: the constructor of a raw type has the erased parameter types
                if raw && matches!(c.what, What::Ctor(i, _) if !self.cls(i).keys.is_empty()) {
                    types.iter_mut().for_each(|(_, t)| *t = strip_args(t));
                }
                let erased = |t: T| if raw { strip_args(&t) } else { t };
                let given: Sub = probe.sub.iter().filter(|(k, _)| !keys.contains(k)).cloned().collect();
                let loosened: Sub = given.iter().cloned().chain(keys.iter().map(|k| (k.clone(), T::Var(format!("{LOOSE}{k}"))))).collect();
                let rigid: Vec<T> = fill.pairs.iter().map(|(_, p)| erased(subst(p, &given))).collect();
                let free: Vec<T> = fill.pairs.iter().map(|(_, p)| erased(subst(p, &loosened))).collect();
                let fits = |loose: bool| -> Vec<Fit> {
                    types.iter().enumerate().map(|(n, (i, p))| match i {
                        &RECV => match recv {
                            Some(T::Opt(_)) if f == Family::Kotlin && !matches!(p, T::Opt(_) | T::Var(_)) => Fit::Maybe,
                            // C# 12.8.10.3: an identity, reference or boxing conversion
                            Some(T::Ext(a, _)) if f == Family::CSharp && matches!(p, T::Ext(b, _) if a != b && numeric(b).is_some()) => Fit::No,
                            Some(r) => self.fit(f, r, p, true),
                            None => Fit::Maybe,
                        },
                        // the parameter is the very type its argument gave
                        i if fill.pairs.iter().any(|(j, d)| i == j && matches!(d, T::Var(k) if keys.contains(k) && self.bounds.borrow().get(k).is_none_or(Option::is_none)))
                            && args[*i].node.is_some_and(|n| self.ex(file, unwrap_arg(n)) == *p) => Fit::Yes,
                        // Java 18.2.1: the value of a lambda takes part in the inference like the other arguments
                        i if f == Family::Java && args[*i].node.is_some_and(|x| Self::is_lambda(unwrap_arg(x))) && self.function(&fill.pairs[n].1).is_some_and(|(_, _, r)| mentions(&r, &keys)) => self.fit_arg(file, &args[*i], &free[n], loose),
                        i => self.fit_arg(file, &args[*i], p, loose),
                    }).collect()
                };
                let loose = fits(true);
                if loose.contains(&Fit::No) {
                    continue;
                }
                // only Java looks for a method without boxing first (JLS 15.12.2)
                let strict = if f == Family::Java { fits(false) } else { loose.clone() };
                ways.push(Way { c: ci, fill, sub, types, rigid, free, strict, loose });
            }
        }
        let taken = |w: &Way| -> Cand { Cand { sub: w.sub.clone(), ..cands[w.c].clone() } };
        // one form per candidate: C# and Java prefer the normal form of a variable parameter
        let mut kept: Vec<Way> = Vec::new();
        for w in ways {
            match kept.iter().position(|k| k.c == w.c) {
                Some(i) => {
                    if kept[i].loose.iter().any(|x| *x != Fit::Yes) && w.loose.iter().all(|x| *x == Fit::Yes) {
                        kept[i] = w;
                    }
                }
                None => kept.push(w),
            }
        }
        // C#: among the overloads of one class that take the arguments, only those of the highest priority are compared
        if f == Family::CSharp && cands.iter().all(|c| c.depth == cands[0].depth && matches!(c.what, What::Fun(_))) {
            let top = kept.iter().filter(|w| w.loose.iter().all(|x| *x == Fit::Yes)).map(|w| cands[w.c].sig.priority).max();
            if let Some(top) = top {
                kept.retain(|w| cands[w.c].sig.priority >= top);
            }
        }
        match kept.len() {
            0 => return None,
            1 => return Some((Hit::One(taken(&kept[0])), kept[0].loose.iter().all(|x| *x == Fit::Yes))),
            _ => {}
        }
        // an argument that meets the same parameter type in every candidate decides nothing
        let neutral = |i: usize| -> bool {
            let mut seen = kept.iter().map(|w| w.types.iter().find(|(k, _)| *k == i).map(|x| &x.1));
            let first = seen.next().flatten();
            first.is_some() && seen.all(|x| x == first)
        };
        let phase = |w: &Way, p: usize| -> Option<bool> {
            let fits = if p == 0 { &w.strict } else { &w.loose };
            if f == Family::Java && w.fill.expanded && p < 2 || fits.contains(&Fit::No) {
                return None;
            }
            Some(w.types.iter().zip(fits).all(|((i, _), x)| *x == Fit::Yes || neutral(*i)))
        };
        let functional = |t: &T| self.function(t).is_some();
        let better = |a: &Way, b: &Way| -> bool {
            let (mut any, mut apart) = (false, false);
            for (n, (i, pa)) in a.types.iter().enumerate() {
                let Some(m) = b.types.iter().position(|(k, _)| k == i) else { continue };
                let pb = &b.types[m].1;
                // C# orders the parameter types the arguments give; Java (18.5.4) and Kotlin ask whether the one method takes
                // whatever the other one takes, its own type parameters left open
                let (own, open) = if f == Family::CSharp { (pa, pb) } else { (&a.rigid[n], &b.free[m]) };
                if own == open || f == Family::CSharp && pa == pb {
                    continue;
                }
                apart = true;
                if functional(pa) && functional(pb) {
                    let lambda = (*i != RECV).then(|| args[*i].node.map(unwrap_arg)).flatten().filter(|n| Self::is_lambda(*n) || self.is_reference(file, *n));
                    if f != Family::CSharp {
                        let subtype = |x: &T, y: &T| self.fit(f, &fixed(x), y, false) == Fit::Yes;
                        let (up, down) = (subtype(own, open), subtype(&b.rigid[m], &a.free[n]));
                        match lambda {
                            _ if up => any |= !down,
                            Some(l) if f == Family::Java => match self.java_lambda_order(file, l, own, open) {
                                Some(true) => any = true,
                                _ => return false,
                            },
                            Some(_) if !down => {}
                            _ => return false,
                        }
                        continue;
                    }
                    if let Some(l) = (*i != RECV).then(|| args[*i].node.map(unwrap_arg)).flatten().filter(|n| Self::is_lambda(*n)) {
                        match self.lambda_order(file, l, pa, pb) {
                            Some(std::cmp::Ordering::Greater) => any = true,
                            Some(std::cmp::Ordering::Equal) => {}
                            // the other one, or the body does not say which
                            _ => return false,
                        }
                        continue;
                    }
                }
                let given = if *i == RECV { recv.cloned() } else { args[*i].node.map(|n| self.ex(file, unwrap_arg(n))) };
                // Kotlin: an integer literal prefers `Int`, then `Long`, `Short`, `Byte`
                if f == Family::Kotlin && *i != RECV {
                    let rank = |t: &T| ["Int", "Long", "Short", "Byte"].iter().position(|n| matches!(t.clone().bare(), T::Cls(j, _) if self.ty(j).lib && self.ty(j).name == *n));
                    if let (Some(x), Some(y)) = (rank(pa), rank(pb)) {
                        if x > y {
                            return false;
                        }
                        any |= x < y;
                        if x != y {
                            continue;
                        }
                    }
                }
                // a parameter of the very type of the argument is at least as specific as any other that takes it
                if f != Family::CSharp && given.as_ref().is_some_and(|t| t.known() && t.clone().bare() == own.clone().bare()) && self.fit(f, &fixed(&b.rigid[m]), &a.free[n], true) != Fit::Yes {
                    any = true;
                    continue;
                }
                // the one supertype of the argument the sources do not declare: a parameter it may meet otherwise is met
                // through that supertype, which is the more specific of the two
                if f != Family::CSharp && given.as_ref().is_some_and(|t| self.only_foreign(t, pa) && self.fit(f, t, pb, true) == Fit::Maybe) && match pb { T::Ext(..) => true, T::Cls(j, _) => self.ty(*j).lib, _ => false } {
                    any = true;
                    continue;
                }
                if f == Family::CSharp && *i != RECV {
                    // `int?` is not the type of an `int`
                    if let Some(at) = given.filter(T::known) {
                        let (x, y) = (*pa == at, *pb == at);
                        let at = at.bare();
                        if x != y {
                            if y {
                                return false;
                            }
                            any = true;
                            continue;
                        }
                        // an array to a span or to an array of a base type: the language version decides
                        let named = |t: &T, n: &str| matches!(t, T::Cls(i, _) if self.ty(*i).lib && (self.ty(*i).name == n || n == "Span" && is_span(&self.ty(*i).name)));
                        if named(&at, "ArrayOf") && named(pa, "Span") != named(pb, "Span") {
                            return false;
                        }
                    }
                }
                let (back, onto) = if f == Family::CSharp { (pb, pa) } else { (&b.rigid[m], &a.free[n]) };
                let (ab, ba) = (self.fit(f, &fixed(own), open, f != Family::Java), self.fit(f, &fixed(back), onto, f != Family::Java));
                match (ab, ba) {
                    (Fit::Yes, Fit::Yes) => {}
                    (Fit::Yes, _) => any = true,
                    // C# 12.6.4.7: of two integer types neither of which converts to the other, the signed one
                    (Fit::No, Fit::No) if f == Family::CSharp && self.signed_over(pa, pb) => any = true,
                    (Fit::No, Fit::No) if f == Family::CSharp && self.signed_over(pb, pa) => return false,
                    (Fit::No, Fit::No) if f == Family::CSharp => {}
                    _ => return false,
                }
            }
            if any {
                return true;
            }
            // C# 12.6.4.3: the rules below order methods whose parameters are the same types
            // (an argument for every parameter counts more than defaults: the compiler asks that first)
            if apart && f == Family::CSharp {
                return a.fill.defaults == 0 && b.fill.defaults > 0 && !a.fill.expanded;
            }
            let (ca, cb) = (&cands[a.c], &cands[b.c]);
            let generic = |c: &Cand| !c.sig.keys.is_empty();
            if f != Family::Java && generic(ca) != generic(cb) {
                return generic(cb);
            }
            if a.fill.expanded != b.fill.expanded {
                return b.fill.expanded;
            }
            if a.fill.defaults != b.fill.defaults {
                return a.fill.defaults < b.fill.defaults;
            }
            if a.fill.expanded && ca.sig.params.len() != cb.sig.params.len() {
                return ca.sig.params.len() > cb.sig.params.len();
            }
            if f == Family::CSharp {
                // C# 12.6.4.3: the more specific parameter types as declared
                let (mut more, mut less) = (false, false);
                for (i, pa) in &a.fill.pairs {
                    if let Some((_, pb)) = b.fill.pairs.iter().find(|(k, _)| k == i) {
                        match specific(pa, pb) {
                            std::cmp::Ordering::Greater => more = true,
                            std::cmp::Ordering::Less => less = true,
                            _ => {}
                        }
                    }
                }
                if more != less {
                    return more;
                }
            }
            // the same parameters declared nearer: an override (or a member that hides it)
            ca.depth < cb.depth && a.types.len() == b.types.len()
        };
        for p in 0..3 {
            let now: Vec<(usize, bool)> = kept.iter().enumerate().filter_map(|(i, w)| phase(w, p).map(|s| (i, s))).collect();
            if !now.iter().any(|(_, sure)| *sure) {
                if now.is_empty() {
                    continue;
                }
                break;
            }
            for (i, sure) in &now {
                if *sure && now.iter().all(|(j, _)| i == j || better(&kept[*i], &kept[*j])) {
                    return Some((Hit::One(taken(&kept[*i])), true));
                }
            }
            break;
        }
        // members of supertypes with the same parameters are one method
        Some((Hit::Many(kept.iter().map(taken).collect()), false))
    }

    /// Kotlin: of the declarations of one function (`expect`, `actual`, the same one in two modules) the nearest to the call. The
    /// default arguments are those of the expected one.
    fn one_platform(&self, file: &File, cands: Vec<Cand>) -> Vec<Cand> {
        let place = |c: &Cand| match c.what {
            What::Fun(f) | What::Ctor(_, Some(f)) => self.funs[f].id.is_some().then(|| distance(&file.path, &self.funs[f].path, c.sig.expect)),
            What::Ctor(i, None) => (!self.ty(i).lib).then(|| self.ty(i).parts.first().map(|(p, _)| distance(&file.path, p, c.sig.expect))).flatten(),
        };
        let mut out: Vec<(Cand, u8)> = Vec::new();
        for c in cands {
            let far = place(&c);
            let twin = |(o, _): &(Cand, u8)| far.is_some() && place(o).is_some() && o.sig.written == c.sig.written && o.sig.params.len() == c.sig.params.len() && o.depth == c.depth
                && match (&o.what, &c.what) {
                    (What::Fun(a), What::Fun(b)) => self.funs[*a].path != self.funs[*b].path,
                    (What::Ctor(a, Some(x)), What::Ctor(b, Some(y))) => (a == b || self.ty(*a).name == self.ty(*b).name) && self.funs[*x].path != self.funs[*y].path,
                    (What::Ctor(a, None), What::Ctor(b, None)) => a != b && self.ty(*a).name == self.ty(*b).name && self.ty(*a).parts.first().map(|p| &p.0) != self.ty(*b).parts.first().map(|p| &p.0),
                    _ => false,
                };
            let (twins, rest): (Vec<_>, Vec<_>) = out.into_iter().partition(twin);
            out = rest;
            let mut all = twins;
            all.push((c, far.unwrap_or(0)));
            // the nearest stay; the default arguments are written once, on any of them
            let near = all.iter().map(|x| x.1).min().unwrap_or(0);
            let defaults: Vec<bool> = (0..all[0].0.sig.params.len()).map(|k| all.iter().any(|(o, _)| o.sig.params[k].default)).collect();
            for (o, d) in all {
                if d == near {
                    let mut sig = (*o.sig).clone();
                    sig.params.iter_mut().zip(&defaults).for_each(|(p, d)| p.default = *d);
                    out.push((Cand { sig: Rc::new(sig), ..o }, d));
                }
            }
        }
        out.into_iter().map(|x| x.0).collect()
    }

    /// The node of a type for a call in a file: the declaration of the nearest source set.
    pub(super) fn node_for(&self, i: usize, path: &str) -> Option<NodeId> {
        let t = self.ty(i);
        t.nodes.iter().min_by_key(|(p, _, e)| distance(path, p, *e)).map(|x| x.1).or(t.id)
    }

    fn signed_over(&self, a: &T, b: &T) -> bool {
        let (T::Ext(a, _), T::Ext(b, _)) = (a.clone().bare(), b.clone().bare()) else { return false };
        match a.as_str() {
            "sbyte" => matches!(b.as_str(), "byte" | "ushort" | "uint" | "nuint" | "ulong"),
            "short" => matches!(b.as_str(), "ushort" | "uint" | "nuint" | "ulong"),
            "int" => matches!(b.as_str(), "uint" | "nuint" | "ulong"),
            "nint" => matches!(b.as_str(), "uint" | "nuint" | "ulong"),
            "long" => b == "ulong",
            _ => false,
        }
    }

    /// Whether `to` is the only supertype of the class `t` that the sources do not declare.
    fn only_foreign(&self, t: &T, to: &T) -> bool {
        let (T::Cls(i, args), T::Ext(name, _)) = (t.clone().bare(), to) else { return false };
        let mut foreign: Vec<String> = self.up(i, &args).0.iter().flat_map(|(j, _, _)| self.supers(*j).ext.clone()).collect();
        foreign.dedup();
        !name.is_empty() && foreign.len() == 1 && foreign[0] == *name
    }

    /// C#: what `find` sees in a lambda taken as a value of the type `place`.
    fn tried<X>(&self, file: &File, l: Node, place: &T, none: X, find: impl FnOnce() -> X) -> X {
        // lambdas inside lambdas are tried as far as real code goes: the same answer whatever is asked first
        if file.trials.borrow().len() >= 3 {
            return none;
        }
        // the parameters are all the body takes from its place
        let place = self.function(place).map_or_else(|| closed(place), |(r, ps, _)| closed(&T::Fun(r.map(Box::new), ps, Box::new(T::Unknown))));
        let range = l.byte_range();
        let mut trials = file.trials.borrow_mut();
        let mut kept = file.tried.borrow_mut();
        let list = match trials.last_mut() {
            Some(t) => t.tried.entry(range.start).or_default(),
            None => kept.entry(range.start).or_default(),
        };
        let known = list.iter().position(|t| t.range == range && t.place == place).map(|i| list.swap_remove(i));
        let (start, level) = (range.start, trials.len());
        trials.push(known.unwrap_or_else(|| Trial { range, place, types: HashMap::new(), hits: HashMap::new(), tried: HashMap::new() }));
        drop((trials, kept));
        let out = find();
        let mut trials = file.trials.borrow_mut();
        trials.truncate(level + 1);
        if let Some(done) = trials.pop() {
            match trials.last_mut() {
                Some(t) => t.tried.entry(start).or_default().push(done),
                None => file.tried.borrow_mut().entry(start).or_default().push(done),
            }
        }
        out
    }

    fn is_async(file: &File, l: Node) -> bool {
        all(l).iter().any(|k| file.t(*k) == "async")
    }

    /// The type of the value the body of a lambda gives, `void` without one; None when it is not known or never comes.
    fn body_value(&self, file: &File, l: Node) -> Option<T> {
        let body = field(l, "body").or_else(|| kid(l, "block"))?;
        let t = if body.kind() == "block" {
            let values: Vec<T> = self.returns(body).into_iter().filter_map(|r| named_children(r).into_iter().next()).map(|e| self.ex(file, e)).collect();
            if values.is_empty() {
                return (!endless(body)).then(|| T::ext("void"));
            }
            self.join(file, values)
        } else {
            self.ex(file, body)
        };
        Some(t).filter(|t| t.known() && !matches!(t, T::Null) && !is_marker(t, NOTHING))
    }

    /// The result of an `async` delegate: `void` for `Task`, `T` for `Task<T>`; None for another type.
    fn awaited(&self, t: &T) -> Option<T> {
        match t {
            T::Cls(i, args) if self.ty(*i).lib && matches!(self.ty(*i).name.as_str(), "Task" | "ValueTask" | "AsyncUnaryCall") => Some(args.first().cloned().unwrap_or_else(|| T::ext("void"))),
            _ => None,
        }
    }

    /// C# 10.7.1, Java 15.12.2.1 and 15.12.2.2: whether the body of a lambda gives what the function type `p` returns.
    fn lambda_converts(&self, file: &File, l: Node, p: &T) -> bool {
        let Some((_, _, mut r)) = self.function(p) else { return true };
        let Some(body) = field(l, "body").or_else(|| kid(l, "block")).filter(|b| b.kind() != "throw_expression") else { return true };
        let void = |t: &T| is_marker(t, "void");
        // Java reads the body only when the lambda writes its parameters
        let java = file.f == Family::Java;
        let read = !java || self.lambda_params(file, l).is_some_and(|ps| ps.iter().all(|(_, t, _)| t.is_some()));
        if !java && Self::is_async(file, l) && !void(&r) {
            match self.awaited(&r) {
                Some(t) => r = t,
                None => return !r.known() || matches!(r, T::Var(_) | T::Ext(..)),
            }
        }
        if body.kind() == "block" {
            let values: Vec<Node> = self.returns(body).into_iter().filter_map(|r| named_children(r).into_iter().next()).collect();
            if values.is_empty() || void(&r) {
                return if void(&r) { values.is_empty() } else { endless(body) || !r.known() && !java };
            }
            return !read || !r.known() || self.tried(file, l, p, true, || values.iter().all(|v| self.gives(file, *v, &r)));
        }
        if java && void(&r) {
            return matches!(body.kind(), "method_invocation" | "assignment_expression" | "update_expression" | "object_creation_expression");
        }
        if void(&r) {
            return !matches!(body.kind(), "identifier" | "member_access_expression" | "binary_expression" | "integer_literal" | "string_literal" | "boolean_literal" | "null_literal" | "real_literal"
                | "default_expression" | "is_pattern_expression" | "typeof_expression" | "lambda_expression" | "cast_expression" | "conditional_expression" | "interpolated_string_expression"
                | "element_access_expression" | "switch_expression" | "tuple_expression" | "as_expression" | "is_expression" | "parenthesized_expression");
        }
        !read || !r.known() || self.tried(file, l, p, true, || !void(&self.ex(file, body)) && self.gives(file, body, &r))
    }

    fn gives(&self, file: &File, value: Node, r: &T) -> bool {
        self.fit_arg(file, &Arg { name: None, node: Some(value), spread: false, trailing: false }, r, true) != Fit::No
    }

    /// C# 12.6.4.5 and 12.6.4.7: which of two delegates a lambda converts to better; None when the type of its body is needed and
    /// not known here.
    fn lambda_order(&self, file: &File, l: Node, a: &T, b: &T) -> Option<std::cmp::Ordering> {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let ((_, pa, mut ra), (_, pb, mut rb)) = (self.function(a)?, self.function(b)?);
        let converts = |a: &T, b: &T| match (self.fit(file.f, &fixed(a), b, true), self.fit(file.f, &fixed(b), a, true)) {
            (Fit::Yes, Fit::Yes) | (Fit::No, Fit::No) => Some(Equal),
            (Fit::Yes, Fit::No) => Some(Greater),
            (Fit::No, Fit::Yes) => Some(Less),
            _ => None,
        };
        if ra == rb {
            return if pa == pb { Some(Equal) } else { converts(a, b) };
        }
        let void = |t: &T| is_marker(t, "void");
        let prefer = |first: bool| Some(if first { Greater } else { Less });
        if Self::is_async(file, l) {
            match (self.awaited(&ra), self.awaited(&rb)) {
                // `async` code without a value takes a delegate that gives a task
                (Some(x), None) if void(&x) && void(&rb) => return prefer(true),
                (None, Some(y)) if void(&y) && void(&ra) => return prefer(false),
                (Some(x), Some(y)) if x != y => (ra, rb) = (x, y),
                (Some(x), None) if void(&rb) => ra = x,
                (None, Some(y)) if void(&ra) => rb = y,
                _ => return None,
            }
        }
        // a body that only throws converts to both
        let body = field(l, "body").or_else(|| kid(l, "block"))?;
        if body.kind() == "throw_expression" || body.kind() == "block" && endless(body) && self.returns(body).is_empty() {
            return if void(&ra) != void(&rb) { prefer(void(&rb)) } else { converts(&ra, &rb) };
        }
        let value = |place: &T| self.tried(file, l, place, None, || self.body_value(file, l));
        let ya = value(a);
        let yb = if pa == pb { ya.clone() } else { value(b) };
        let (ya, yb) = (ya?, yb?);
        if void(&ra) != void(&rb) {
            return if void(&ya) != void(&yb) { None } else { prefer(void(&ya) == void(&ra)) };
        }
        // what the body gives decides the parameters the arguments leave open
        let filled = |r: &T, y: &T| {
            let mut keys = Vec::new();
            loose_keys(r, &mut keys);
            let mut sub = Vec::new();
            self.unify(file.f, r, y, &keys, &mut sub);
            sub.retain(|(k, _)| !k.ends_with(EXACT));
            subst(r, &sub)
        };
        let (ra, rb) = (filled(&ra, &ya), filled(&rb, &yb));
        // the delegate that gives the very type of the body, else the one whose result converts to the other
        if (ya == ra) != (yb == rb) {
            return prefer(ya == ra);
        }
        if ra == rb { Some(Equal) } else { converts(&ra, &rb) }
    }

    /// Java 15.12.2.5: whether the function type `a` is the more specific one for a lambda with written parameters or for a
    /// reference to the only method of its name; None: nobody can say.
    fn java_lambda_order(&self, file: &File, l: Node, a: &T, b: &T) -> Option<bool> {
        let ((_, pa, ra), (_, pb, rb)) = (self.function(a)?, self.function(b)?);
        let void = |t: &T| is_marker(t, "void");
        let primitive = |t: &T| self.primitive(file.f, t);
        let written = Self::is_lambda(l) && self.lambda_params(file, l).is_some_and(|ps| ps.iter().all(|(_, t, _)| t.is_some()));
        if !written && Self::is_lambda(l) || pa.len() != pb.len() || !pa.iter().zip(&pb).all(|(x, y)| x == y || self.equal(file.f, &fixed(x), y) == Fit::Yes) {
            return None;
        }
        if void(&rb) {
            return Some(!void(&ra));
        }
        if void(&ra) {
            return Some(false);
        }
        if primitive(&ra) != primitive(&rb) {
            let value = if Self::is_lambda(l) { self.body_value(file, l)? } else { Some(self.reference_result(file, l)).filter(T::known)? };
            return Some(primitive(&value) == primitive(&ra));
        }
        Some(ra != rb && self.fit(file.f, &fixed(&ra), &rb, false) == Fit::Yes)
    }

    /// The `return` statements of a body, nested functions excluded.
    pub(super) fn returns<'t>(&self, body: Node<'t>) -> Vec<Node<'t>> {
        let mut out = Vec::new();
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            if n.kind() == "return_statement" {
                out.push(n);
            }
            if !(Self::is_lambda(n) || FUN_KINDS.contains(&n.kind()) || TYPE_KINDS.contains(&n.kind())) || n.id() == body.id() {
                stack.extend(named_children(n));
            }
        }
        out
    }

    /// The members `name` of a type, nearest first.
    pub(super) fn members(&self, t: &T, name: &str) -> Vec<Cand> {
        let mut out = Vec::new();
        let T::Cls(i, args) = t else {
            return match t {
                T::Var(k) => {
                    self.bounds_of(k).iter().filter(|b| !matches!(b, T::Var(_))).map(|b| self.members(b, name)).find(|l| !l.is_empty()).unwrap_or_default()
                }
                T::Opt(t) => self.members(t, name),
                _ => out,
            };
        };
        let f = self.ty(*i).f;
        let class = f == Family::CSharp && self.cls(*i).kind != "interface";
        for (j, a, depth) in self.up(*i, args).0 {
            let c = self.cls(j);
            // C#: the members of the interfaces of a class are not members of the class (the library classes declared here
            // leave theirs to the interfaces)
            if class && c.kind == "interface" && !self.ty(*i).lib {
                continue;
            }
            if let Some(list) = c.funs.get(name) {
                let sub = self.sub_of(j, &a);
                for &m in list {
                    if let Some(sig) = self.sig(m) {
                        // JLS 8.4.8: a private method, a static one of an interface are not inherited
                        if f == Family::Java && depth > 0 && (sig.private || sig.is_static && c.kind == "interface") {
                            continue;
                        }
                        // a member extension is not a member of the type
                        let again = self.ty(j).lib && out.iter().any(|x: &Cand| x.sig.params.len() == sig.params.len() && x.sig.params.iter().zip(&sig.params).all(|(a, b)| subst(&a.ty, &x.sub) == subst(&b.ty, &sub)));
                        if (sig.recv.is_none() || f == Family::CSharp) && !again {
                            out.push(Cand { what: What::Fun(m), sig, sub: sub.clone(), depth });
                        }
                    }
                }
            }
        }
        if f != Family::CSharp && out.len() > 1 {
            // a method declared again nearer hides the one it overrides; Kotlin overrides keep its default arguments
            let interface = |c: &Cand| match c.what {
                What::Fun(f) => self.file(&self.funs[f].path).and_then(|file| decl_at(file.root(), self.funs[f].start, FUN_KINDS).and_then(|d| self.this_class(&file, d))).is_some_and(|i| self.cls(i).kind == "interface"),
                _ => false,
            };
            let mut kept: Vec<Cand> = Vec::new();
            for c in out {
                let below = |k: &Cand| k.depth < c.depth || k.depth != 0 && interface(&c) && !interface(k);
                let types = |c: &Cand| -> Vec<T> { c.sig.params.iter().map(|p| subst(&p.ty, &c.sub)).collect() };
                let mine = types(&c);
                // the method of the superclass, not the one of an interface it implements (named by both)
                if !interface(&c) {
                    kept.retain(|k| !(interface(k) && k.depth >= c.depth && k.depth != 0 && k.sig.params.len() == mine.len() && k.sig.keys.len() == c.sig.keys.len() && types(k) == mine));
                }
                match kept.iter_mut().find(|k| below(k) && k.sig.params.len() == mine.len() && k.sig.keys.len() == c.sig.keys.len() && types(k).iter().zip(&mine).all(|(a, b)| a == b || !a.known() || !b.known() || !c.sig.keys.is_empty())) {
                    Some(k) => {
                        if k.sig.params.iter().zip(&c.sig.params).any(|(a, b)| b.default && !a.default) {
                            let mut sig = (*k.sig).clone();
                            for (a, b) in sig.params.iter_mut().zip(&c.sig.params) {
                                a.default |= b.default;
                            }
                            k.sig = Rc::new(sig);
                        }
                    }
                    None => kept.push(c),
                }
            }
            return kept;
        }
        out
    }

    /// Whether the call can name the candidate: a private member only from inside its class (Java: its file).
    pub(super) fn accessible(&self, file: &File, at: Node, c: &Cand) -> bool {
        if c.sig.hidden {
            return false;
        }
        if c.sig.protected {
            // from a subclass or from inside the class
            if let What::Fun(f) = c.what {
                let owner = self.file(&self.funs[f].path).and_then(|home| decl_at(home.root(), self.funs[f].start, FUN_KINDS).and_then(|d| self.this_class(&home, d)));
                let mut n = Some(at);
                while let (Some(x), Some(owner)) = (n, owner) {
                    if (TYPE_KINDS.contains(&x.kind()) || anonymous_class(x)) && self.type_of_decl(file, x).is_some_and(|i| self.up(i, &[]).0.iter().any(|(j, _, _)| *j == owner)) {
                        return true;
                    }
                    n = x.parent();
                }
                return owner.is_none();
            }
        }
        if c.sig.package {
            if let What::Fun(f) | What::Ctor(_, Some(f)) = c.what {
                let home = self.file(&self.funs[f].path);
                return self.funs[f].id.is_none() || home.is_none_or(|home| self.head(&home).package == self.head(file).package);
            }
        }
        if !c.sig.private {
            return true;
        }
        let f = match c.what {
            What::Fun(f) | What::Ctor(_, Some(f)) => f,
            What::Ctor(i, None) => {
                let mut n = Some(at);
                while let Some(x) = n {
                    if TYPE_KINDS.contains(&x.kind()) && self.type_of_decl(file, x) == Some(i) {
                        return true;
                    }
                    n = x.parent();
                }
                return false;
            }
        };
        let fun = &self.funs[f];
        if file.f != Family::CSharp && fun.path != file.path {
            return false;
        }
        if file.f == Family::Java {
            return true;
        }
        let Some(home) = self.file(&fun.path) else { return true };
        let Some(owner) = decl_at(home.root(), fun.start, FUN_KINDS).and_then(|d| self.class_around(&home, d)) else { return true };
        // Kotlin: the class around a companion sees its private members
        let around = (file.f == Family::Kotlin && self.cls(owner).kind == "companion").then(|| self.ty(owner).outer).flatten();
        let mut n = Some(at);
        while let Some(x) = n {
            if TYPE_KINDS.contains(&x.kind()) && self.type_of_decl(file, x).is_some_and(|i| i == owner || Some(i) == around) {
                return true;
            }
            n = x.parent();
        }
        false
    }

    /// Adds the choice of a further level: true when the search is over. A choice that rests on an unknown argument type
    /// stands only when no further level offers another.
    /// a further candidate whose parameters take nothing the nearer one refuses is no alternative to it.
    pub(super) fn settle(&self, file: &File, args: &[Arg], pending: &mut Option<Hit>, found: Option<(Hit, bool)>) -> bool {
        let Some((h, sure)) = found else { return false };
        let list = |h: &Hit| match h {
            Hit::One(c) => vec![c.clone()],
            Hit::Many(c) => c.clone(),
            _ => Vec::new(),
        };
        match pending {
            None => {
                *pending = Some(h);
                sure
            }
            Some(p) => {
                let mut all = list(p);
                let nearer = if let [one] = all.as_slice() { Some(one.clone()) } else { None };
                for c in list(&h) {
                    if nearer.as_ref().is_some_and(|k| self.covers(file.f, k, &c, args)) {
                        continue;
                    }
                    let same = |x: &Cand| matches!((&x.what, &c.what), (What::Fun(a), What::Fun(b)) if a == b) || matches!((&x.what, &c.what), (What::Ctor(a, f), What::Ctor(b, g)) if a == b && f == g);
                    if !all.iter().any(same) {
                        all.push(c);
                    }
                }
                if all.len() == 1 {
                    return sure;
                }
                *pending = Some(Hit::Many(all));
                true
            }
        }
    }

    /// Whether the candidate `near` takes every argument list `far` takes, of the arguments written.
    fn covers(&self, f: Family, near: &Cand, far: &Cand, args: &[Arg]) -> bool {
        let filled = |c: &Cand| -> Option<Vec<(usize, T)>> {
            let fill = self.fills(f, &c.sig, args).into_iter().next().filter(|x| !x.expanded)?;
            Some(fill.pairs.into_iter().map(|(i, p)| (i, subst(&p, &c.sub))).collect())
        };
        let (Some(a), Some(b)) = (filled(near), filled(far)) else { return false };
        near.sig.keys.is_empty() && far.sig.keys.is_empty() && a.len() == b.len()
            && a.iter().all(|(i, p)| b.iter().find(|(j, _)| i == j).is_some_and(|(_, q)| p.known() && q.known() && (p == q || self.fit(f, q, p, false) == Fit::Yes)))
    }

    /// Candidates of several levels chosen as the language does: C# stops at the nearest class with an applicable one.
    pub(super) fn choose_levels(&self, file: &File, at: Node, cands: Vec<Cand>, args: &[Arg], targs: &[T]) -> Option<(Hit, bool)> {
        if file.f != Family::CSharp {
            return self.choose(file, at, cands, args, targs, None);
        }
        let mut depths: Vec<usize> = cands.iter().map(|c| c.depth).collect();
        depths.dedup();
        let mut pending = None;
        for d in depths {
            let level: Vec<Cand> = cands.iter().filter(|c| c.depth == d && !c.sig.is_override).cloned().collect();
            if self.settle(file, args, &mut pending, self.choose(file, at, level, args, targs, None)) {
                return pending.map(|h| (self.overriding(h, &cands), true));
            }
        }
        if let Some(h) = pending {
            return Some((self.overriding(h, &cands), false));
        }
        // only overrides in sight: the member they override is declared elsewhere
        self.choose(file, at, cands, args, targs, None)
    }

    /// The only method a call can name, by elimination: when no candidate takes the arguments as they are read here, and every
    /// member of the class `t` is seen, the one that takes their number is it (the source compiles; a type was not read well).
    fn eliminated(&self, file: &File, at: Node, t: Option<usize>, cands: &[Cand], c: &Call) -> Option<Hit> {
        if file.f == Family::Kotlin || t.is_some_and(|i| self.up(i, &[]).1 || self.unseen(i, &c.name)) {
            return None;
        }
        let mut able = cands.iter().filter(|x| !(file.f == Family::CSharp && x.sig.is_override) && self.accessible(file, at, x) && !self.fills(file.f, &x.sig, &c.args).is_empty()
            && (c.targs.is_empty() || x.sig.keys.len() == c.targs.len()));
        let one = able.next()?;
        (able.next().is_none() && !self.is_lib(one)).then(|| Hit::One(one.clone()))
    }

    /// C#: the nearest override of the chosen method.
    pub(super) fn overriding(&self, h: Hit, cands: &[Cand]) -> Hit {
        let Hit::One(c) = &h else { return h };
        let same = |o: &Cand| {
            // the type parameters of the two methods are the same ones by position
            let keys: Sub = o.sig.keys.iter().cloned().zip(c.sig.keys.iter().map(|k| T::Var(k.clone()))).collect();
            let own: Sub = c.sub.iter().filter(|(k, _)| !c.sig.keys.contains(k)).cloned().collect();
            o.sig.is_override && o.depth < c.depth && o.sig.params.len() == c.sig.params.len() && o.sig.keys.len() == c.sig.keys.len()
                && o.sig.params.iter().zip(&c.sig.params).all(|(p, q)| subst(&subst(&p.ty, &keys), &o.sub) == subst(&q.ty, &own))
        };
        if let Some(o) = cands.iter().filter(|o| same(o)).min_by_key(|o| o.depth) {
            return Hit::One(Cand { sub: [o.sub.clone(), c.sub.clone()].concat(), ..o.clone() });
        }
        // an override with a parameter type nobody knows here
        let alike = |o: &Cand| o.sig.params.len() == c.sig.params.len() && o.sig.keys.len() == c.sig.keys.len();
        let unsure = cands.iter().filter(|o| o.sig.is_override && o.depth < c.depth && alike(o) && o.sig.params.iter().any(|p| !p.ty.known())
            && o.sig.params.iter().zip(&c.sig.params).all(|(p, q)| !p.ty.known() || !q.ty.known() || subst(&p.ty, &o.sub) == subst(&q.ty, &c.sub))).min_by_key(|o| o.depth);
        match unsure {
            None => h,
            Some(o) if cands.iter().filter(|x| !x.sig.is_override && alike(x)).count() == 1 => Hit::One(Cand { sub: [o.sub.clone(), c.sub.clone()].concat(), ..o.clone() }),
            Some(o) => Hit::Many(vec![o.clone(), c.clone()]),
        }
    }

    pub(super) fn hit(&self, file: &File, n: Node) -> Hit {
        if let Some(h) = file.hit_known(n) {
            return h;
        }
        // a long chain is answered from its first call, so the recursion stays short
        let mut chain = Vec::new();
        let mut at = n;
        while let Some(e) = self.receiver_node(at).filter(|e| call_kinds(file.f).contains(&e.kind()) && file.hit_known(*e).is_none()) {
            chain.push(e);
            at = e;
        }
        for e in chain.into_iter().rev().take(4000) {
            let _ = self.ex(file, e);
        }
        let before = self.cut.get();
        self.cut.set(false);
        let h = self.guard(1, file.busy_key(n), Hit::No, || self.hit_inner(file, n).unwrap_or(Hit::No));
        if !self.cut.get() {
            file.keep_hit(n, h.clone());
        }
        self.cut.set(before || self.cut.get());
        h
    }

    pub(super) fn receiver_node<'t>(&self, n: Node<'t>) -> Option<Node<'t>> {
        let e = match n.kind() {
            "method_invocation" => field(n, "object"),
            "invocation_expression" => {
                let f = field(n, "function")?;
                field(f, "expression").or_else(|| field(f, "condition"))
            }
            "call_expression" => {
                let c = named_children(n).into_iter().next()?;
                match c.kind() {
                    "navigation_expression" => named_children(c).into_iter().next(),
                    "call_expression" => return self.receiver_node(c),
                    _ => None,
                }
            }
            _ => None,
        };
        e
    }

    pub(super) fn targs(&self, file: &File, c: &Call) -> Vec<T> {
        c.targs.iter().map(|t| self.type_node(file, *t)).collect()
    }

    pub(super) fn ctor(&self, file: &File, at: Node, i: usize, given: &[T], args: &[Arg]) -> Hit {
        let c = self.cls(i);
        let value = T::Cls(i, { let mut a = given.to_vec(); a.resize(c.keys.len(), marker(FREE, Vec::new())); a });
        if c.partial || c.kind == "interface" || c.kind == "companion" {
            return Hit::Val(value);
        }
        let sub: Sub = c.keys.iter().cloned().zip(given.iter().cloned()).filter(|(_, t)| t.known() && !is_marker(t, FREE)).collect();
        let mut cands: Vec<Cand> = c.ctors.iter().filter_map(|&f| Some(Cand { what: What::Ctor(i, Some(f)), sig: self.sig(f)?, sub: sub.clone(), depth: 0 })).filter(|c| !c.sig.is_static).collect();
        if c.primary.is_some() || cands.is_empty() || c.kind == "struct" && !cands.iter().any(|c| c.sig.params.is_empty()) {
            cands.push(Cand { what: What::Ctor(i, None), sig: self.primary(i), sub, depth: 0 });
        }
        let call = Call { recv: R::None, name: String::new(), args: args.to_vec(), targs: Vec::new() };
        self.choose(file, at, cands.clone(), args, &[], None).map(|x| x.0).or_else(|| self.eliminated(file, at, None, &cands, &call)).unwrap_or(Hit::Val(value))
    }

    /// The innermost class-like declaration around a node, anonymous ones included.
    pub(super) fn this_class(&self, file: &File, at: Node) -> Option<usize> {
        let mut n = at.parent();
        let mut child = at;
        while let Some(x) = n {
            if TYPE_KINDS.contains(&x.kind()) || anonymous_class(x) && matches!(child.kind(), "class_body") {
                return self.type_of_decl(file, x);
            }
            child = x;
            n = x.parent();
        }
        None
    }

    pub(super) fn hit_inner(&self, file: &File, n: Node) -> Option<Hit> {
        let c = self.call(file, n)?;
        let f = file.f;
        match &c.recv {
            R::New(ty) => {
                // Java `outer.new Inner(…)`: a member class of the value's type
                let outer = named_children(n).into_iter().next().filter(|o| f == Family::Java && ty.is_some_and(|t| o.end_byte() <= t.start_byte()) && !matches!(o.kind(), "type_arguments" | "marker_annotation" | "annotation"));
                if let (Some(o), Some(t)) = (outer, ty) {
                    let T::Cls(i, _) = self.ex(file, o) else { return None };
                    let j = self.nested(i, file.t(*t).split('<').next().unwrap_or("").trim())?;
                    return Some(self.ctor(file, n, j, &[], &c.args));
                }
                let t = match ty {
                    Some(t) => self.type_node(file, *t),
                    None => self.wanted(file, n),
                }
                .bare();
                match t {
                    T::Cls(i, args) => Some(self.ctor(file, n, i, &args, &c.args)),
                    t @ T::Ext(..) => Some(Hit::Val(t)),
                    _ => None,
                }
            }
            R::Base(ty) => match self.type_node(file, *ty) {
                T::Cls(i, args) => Some(self.ctor(file, n, i, &args, &c.args)),
                _ => None,
            },
            R::Deleg(up) => {
                let i = self.class_around(file, n)?;
                if !up {
                    let T::Cls(i, args) = self.this_of(i) else { return None };
                    return Some(self.ctor(file, n, i, &args, &c.args));
                }
                let s = self.supers(i).list.iter().find(|s| matches!(s, T::Cls(j, _) if self.cls(*j).kind != "interface") && !self.top(s)).cloned();
                match s {
                    Some(T::Cls(j, args)) => Some(self.ctor(file, n, j, &args, &c.args)),
                    _ => None,
                }
            }
            R::Super(q) => {
                let i = self.this_class(file, n)?;
                let wanted = q.map(|q| self.type_node(file, q));
                let mut cands = Vec::new();
                let mut list = self.supers(i).list.clone();
                if f == Family::Java && q.is_none() {
                    // JLS 15.11.2: the superclass, never an interface
                    list.retain(|s| matches!(s, T::Cls(j, _) if self.cls(*j).kind != "interface"));
                }
                if f == Family::Kotlin {
                    // the superclass first: its method is the one of the interfaces it shares a method with
                    list.sort_by_key(|s| matches!(s, T::Cls(j, _) if self.cls(*j).kind == "interface"));
                }
                for s in list.iter().filter(|s| list.len() == 1 || !self.top(s)) {
                    if wanted.as_ref().is_none_or(|w| matches!((w, s), (T::Cls(a, _), T::Cls(b, _)) if a == b)) {
                        for m in self.members(s, &c.name) {
                            let types = |c: &Cand| -> Vec<T> { c.sig.params.iter().map(|p| subst(&p.ty, &c.sub)).collect() };
                            let same = |x: &Cand| matches!((&x.what, &m.what), (What::Fun(a), What::Fun(b)) if a == b) || f == Family::Kotlin && q.is_none() && x.sig.keys.len() == m.sig.keys.len() && types(x) == types(&m);
                            if !cands.iter().any(same) {
                                cands.push(m);
                            }
                        }
                    }
                }
                // a base outside the repository may declare it nearer
                if !self.supers(i).ext.is_empty() && cands.iter().all(|c| self.is_lib(c)) {
                    return None;
                }
                let h = self.choose_levels(file, n, cands, &c.args, &self.targs(file, &c))?.0;
                let hidden = list.iter().any(|s| !self.proven(file, s, &c, Some(&h)));
                (!hidden).then_some(h)
            }
            R::Expr(e, safe) => self.member_call(file, n, *e, *safe, &c),
            R::None => match f {
                Family::Kotlin => self.kotlin_free(file, n, &c),
                _ => self.class_free(file, n, &c),
            },
        }
    }

    pub(super) fn is_lib(&self, c: &Cand) -> bool {
        match c.what {
            What::Fun(f) => self.funs[f].id.is_none(),
            What::Ctor(i, _) => self.ty(i).lib,
        }
    }

    pub(super) fn member_call(&self, file: &File, n: Node, e: Node, safe: bool, c: &Call) -> Option<Hit> {
        let f = file.f;
        let targs = self.targs(file, c);
        let r = self.ex(file, e);
        // Java: the class body after `new T()` declares the members of the value
        let made = unwrap_arg(e);
        let r = if f == Family::Java && r.known() && anonymous_class(made) { self.type_of_decl(file, made).map_or(r, |i| T::Cls(i, Vec::new())) } else { r };
        if c.name.is_empty() {
            return self.invoke(file, n, &r, c);
        }
        if let T::Static(i) = r {
            return self.static_call(file, n, &self.owner(file, e, i), i, c, &targs);
        }
        if matches!(r.clone().bare(), T::Ext(..) | T::Unknown | T::Var(_)) && c.args.is_empty() {
            // the methods every object has: their result is known whatever the receiver is
            let any = match (f, c.name.as_str()) {
                (Family::CSharp, "ToString") | (_, "toString") => Some(self.std(f, "String")),
                (Family::Kotlin, "hashCode") => Some(self.std(f, "Int")),
                (Family::CSharp, "GetHashCode") | (Family::Java, "hashCode") => Some(T::ext("int")),
                (Family::Java, "getClass") => Some(self.lib_type(f, "Class", vec![marker(STAR, Vec::new())])),
                _ => None,
            };
            if let Some(t) = any {
                return Some(Hit::Val(t));
            }
        }
        if !r.known() {
            return if f == Family::Kotlin { self.packaged(file, n, e, c, &targs) } else { None };
        }
        // Kotlin `x.f()` with `x` nullable: a smart cast made it non-null, or `f` takes a nullable receiver
        if f == Family::Kotlin && !safe && matches!(r, T::Opt(_)) {
            if let Some((h, _)) = self.extension(file, n, &r, c, &targs, true) {
                return Some(h);
            }
        }
        let t = r.bare();
        let mut pending = None;
        let methods = self.members(&t, &c.name);
        let of = if let T::Cls(i, _) = &t { Some(*i) } else { None };
        let mut own = self.choose_levels(file, n, methods.clone(), &c.args, &targs);
        if own.is_none() && f == Family::Java {
            own = self.eliminated(file, n, of, &methods, c).map(|h| (h, false));
        }
        if own.is_some() && !self.proven(file, &t, c, own.as_ref().map(|x| &x.0)) {
            return None;
        }
        if self.settle(file, &c.args, &mut pending, own) {
            return pending;
        }
        if pending.is_some() {
            if f != Family::Java {
                self.settle(file, &c.args, &mut pending, self.extension(file, n, &t, c, &targs, false));
            }
            return pending;
        }
        if matches!(c.name.as_str(), "invoke" | "Invoke") {
            if let Some((_, _, r)) = self.function(&t) {
                return Some(Hit::Val(r));
            }
        }
        if let Some(ty) = self.added(&t, &c.name, c.args.len()) {
            return Some(self.made(&t, ty));
        }
        if f == Family::Java {
            return None;
        }
        // Kotlin `x.Inner(…)`: an inner class of the value's class
        if let (Family::Kotlin, T::Cls(i, _)) = (f, &t) {
            // `Object.Nested(…)`
            let object = matches!(self.cls(*i).kind, "object" | "companion") && !self.ty(*i).name.is_empty();
            if let Some(j) = self.nested(*i, &c.name).filter(|j| self.cls(*j).inner || object && matches!(self.cls(*j).kind, "class" | "enum")) {
                return Some(self.classifier(file, n, j, c, &targs).unwrap_or_else(|| self.ctor(file, n, j, &targs, &c.args)));
            }
        }
        if let Some(ty) = self.member_field(&t, &c.name) {
            if let Some(h) = self.invoke(file, n, &ty, c) {
                return Some(h);
            }
            if !ty.known() {
                return None;
            }
        }
        let found = self.extension(file, n, &t, c, &targs, false).map(|x| x.0);
        // C#: no extension method of that name either
        let extended = self.ext.get(&(f, c.name.clone())).into_iter().flatten().any(|&i| self.extension_visible(file, n, i));
        found.or_else(|| if f == Family::CSharp && !extended { self.eliminated(file, n, of, &methods, c) } else { None })
    }

    /// The value of a member the language adds to a type, which no source declares: `copy`, `component1` of a Kotlin data
    /// class, `values`, `valueOf` of an enumeration, the accessors of a Java record, `Deconstruct` of a C# one.
    pub(super) fn added(&self, t: &T, name: &str, count: usize) -> Option<T> {
        let T::Cls(i, _) = t else { return None };
        let ty = self.ty(*i);
        let k = self.cls(*i);
        if ty.lib {
            return None;
        }
        let is = |word: &str| self.file(&ty.parts[0].0).is_some_and(|file| {
            decl_at(file.root(), ty.parts[0].1, TYPE_KINDS).and_then(|n| kid(n, "modifiers").map(|m| file.t(m).split_whitespace().any(|w| w == word))).unwrap_or(false)
        });
        match (ty.f, k.kind) {
            (Family::Kotlin, "enum") if name == "values" && count == 0 => Some(self.array(Family::Kotlin, t.clone())),
            (_, "enum") if ty.f != Family::CSharp && name == "valueOf" && count == 1 => Some(t.clone()),
            (Family::Java, "enum") if name == "values" && count == 0 => Some(self.array(Family::Java, t.clone())),
            (Family::Java, "record") if count == 0 => self.member_field(t, name),
            (Family::CSharp, "record") if name == "Deconstruct" && k.primary.is_some() || name == "PrintMembers" && k.kind == "record" => Some(T::Unknown),
            (Family::Kotlin, "class") if name == "copy" && is("data") => Some(t.clone()),
            (Family::Kotlin, "class") if name.starts_with("component") && count == 0 && is("data") => {
                let j = name["component".len()..].parse::<usize>().ok()?.checked_sub(1)?;
                (j < self.primary(*i).params.len()).then(|| self.component_of(t, j))
            }
            _ => None,
        }
    }

    /// the call of a member the language adds to the class `t`.
    fn made(&self, t: &T, value: T) -> Hit {
        match t {
            T::Cls(i, _) if !self.ty(*i).lib => Hit::Made(*i, value),
            _ => Hit::Val(value),
        }
    }

    fn component_of(&self, t: &T, j: usize) -> T {
        let T::Cls(i, args) = t else { return T::Unknown };
        self.primary(*i).params.get(j).map_or(T::Unknown, |p| subst(&p.ty, &self.sub_of(*i, args)))
    }

    /// Java and Kotlin choose among the methods of the class and of all its supertypes: when one of them is not seen here, the
    /// choice stands only for the very types of the arguments (whatever a supertype declares with those is overridden). C#
    /// stops at the nearest class with a method that takes the call.
    pub(super) fn proven(&self, file: &File, t: &T, c: &Call, h: Option<&Hit>) -> bool {
        let T::Cls(i, _) = t else { return true };
        let Some(Hit::One(k)) = h else { return true };
        let over = k.sig.is_override.then_some(k.sig.params.len());
        if file.f == Family::CSharp || self.is_lib(k) || !self.outbids(*i, &c.name, c.args.len(), over) {
            return true;
        }
        if k.sig.params.len() != c.args.len() || k.sig.params.iter().any(|p| p.vararg) {
            return false;
        }
        c.args.iter().zip(&k.sig.params).all(|(a, p)| {
            let Some(n) = a.node.map(unwrap_arg) else { return false };
            let p = subst(&p.ty, &k.sub);
            // a function has no type of its own: only the parameter gives it one
            Self::is_lambda(n) || self.is_reference(file, n) || p.known() && self.equal(file.f, &self.ex(file, n).bare(), &p.bare()) == Fit::Yes
        })
    }

    /// Kotlin `a.b.f(…)` with `a.b` a package of the repository.
    pub(super) fn packaged(&self, file: &File, n: Node, e: Node, c: &Call, targs: &[T]) -> Option<Hit> {
        let path = self.dotted(file, e)?;
        let mut from = e;
        loop {
            match self.bind(file, &path[0], from) {
                Bind::Class(x) => {
                    if self.type_of_decl(file, x).is_none_or(|i| self.member_field(&self.this_of(i), &path[0]).is_some()) {
                        return None;
                    }
                    from = x;
                }
                Bind::Top => break,
                _ => return None,
            }
        }
        let found = self.kt.as_ref()?.borrow().package_members(&path.join("."), &c.name);
        let mut cands = Vec::new();
        for d in found {
            if let Some(&i) = self.kt_fun.get(&d) {
                cands.extend(self.sig(i).filter(|s| s.recv.is_none()).map(|sig| Cand { what: What::Fun(i), sig, sub: Vec::new(), depth: 0 }));
            } else if let Some(&i) = self.kt_type.get(&d) {
                cands.extend(self.ctor_cands(i, targs));
            }
        }
        self.choose(file, n, cands, &c.args, targs, None).map(|x| x.0)
    }

    /// The call of a value: a function type, a functional interface, a class with `operator fun invoke`.
    pub(super) fn invoke(&self, file: &File, n: Node, t: &T, c: &Call) -> Option<Hit> {
        if file.f == Family::Kotlin {
            if let T::Cls(..) = t.clone().bare() {
                return self.choose(file, n, self.members(&t.clone().bare(), "invoke"), &c.args, &[], None).map(|x| x.0);
            }
        }
        let (_, _, r) = self.function(t)?;
        Some(Hit::Val(r))
    }

    /// The type a name stands for before `.`: C# writes the arguments of a generic one (`Policy<int>.Handle(…)`).
    pub(super) fn owner(&self, file: &File, e: Node, i: usize) -> T {
        let written = file.f == Family::CSharp && (e.kind() == "generic_name" || field(e, "name").is_some_and(|m| m.kind() == "generic_name"));
        match written.then(|| self.type_node(file, e)) {
            Some(T::Cls(j, args)) if i == j => T::Cls(j, args),
            _ => self.this_of(i),
        }
    }

    pub(super) fn static_call(&self, file: &File, n: Node, of: &T, i: usize, c: &Call, targs: &[T]) -> Option<Hit> {
        let k = self.cls(i);
        if file.f == Family::Kotlin {
            if let Some(&j) = k.nested.get(&c.name).filter(|j| !matches!(self.cls(**j).kind, "object" | "companion")) {
                return Some(self.classifier(file, n, j, c, targs).unwrap_or_else(|| self.ctor(file, n, j, targs, &c.args)));
            }
            if let Some(j) = k.companion {
                let t = self.this_of(j);
                if let Some((h, _)) = self.choose(file, n, self.members(&t, &c.name), &c.args, targs, None) {
                    return Some(h);
                }
                if let Some(h) = self.member_field(&t, &c.name).and_then(|ty| self.invoke(file, n, &ty, c)) {
                    return Some(h);
                }
                if let Some((h, _)) = self.extension(file, n, &t, c, targs, false) {
                    return Some(h);
                }
            }
            if k.kind == "enum" {
                return match c.name.as_str() {
                    "valueOf" => Some(Hit::Made(i, T::Cls(i, Vec::new()))),
                    "values" => Some(Hit::Made(i, self.array(Family::Kotlin, T::Cls(i, Vec::new())))),
                    _ => None,
                };
            }
            return None;
        }
        let written = *of != self.this_of(i);
        let cands: Vec<Cand> = self.members(of, &c.name).into_iter().map(plain).filter(|c| c.sig.is_static)
            .map(|mut c| {
                if !written {
                    // the class arguments are not written
                    c.sub.iter_mut().for_each(|(_, t)| *t = marker(FREE, Vec::new()));
                }
                c
            }).collect();
        if let Some(h) = self.choose_levels(file, n, cands.clone(), &c.args, targs).map(|x| x.0).or_else(|| self.eliminated(file, n, Some(i), &cands, c)) {
            return Some(h);
        }
        if k.kind == "enum" && file.f == Family::Java {
            return match (c.name.as_str(), c.args.len()) {
                ("valueOf", 1) => Some(Hit::Made(i, T::Cls(i, Vec::new()))),
                ("values", 0) => Some(Hit::Made(i, self.array(Family::Java, T::Cls(i, Vec::new())))),
                _ => None,
            };
        }
        let ty = self.member_field(of, &c.name)?;
        self.invoke(file, n, &ty, c)
    }

    /// Extension functions on `t` visible at the call. `nullable`: only those that take a nullable receiver.
    pub(super) fn extension(&self, file: &File, n: Node, t: &T, c: &Call, targs: &[T], nullable: bool) -> Option<(Hit, bool)> {
        let f = file.f;
        let cand = |i: usize, sub: Sub| -> Option<Cand> { Some(Cand { what: What::Fun(i), sig: self.sig(i).filter(|s| s.recv.is_some())?, sub, depth: 0 }) };
        if f == Family::CSharp {
            let cands: Vec<Cand> = self.ext.get(&(f, c.name.clone())).into_iter().flatten().filter(|&&i| self.extension_visible(file, n, i)).filter_map(|&i| cand(i, Vec::new())).collect();
            let found = self.choose(file, n, cands, &c.args, targs, Some(t));
            // `source.OrderBy(…)` on a type of another library: it may be `Queryable`'s, or its own
            let strange = matches!(t, T::Ext(x, _) if !members::known(f, x));
            return found.filter(|(h, _)| !(strange && matches!(h, Hit::One(c) if self.is_lib(c))));
        }
        // an extension declared in the functions around the call hides those declared further out
        let mut from = n;
        while let Some(d) = self.local_function(file, &c.name, from) {
            let found = self.fun_at.get(&(file.path.clone(), d.start_byte())).and_then(|&i| cand(i, Vec::new())).into_iter().collect();
            if let Some(h) = self.choose(file, n, found, &c.args, targs, Some(t)) {
                return Some(h);
            }
            from = d;
        }
        let takes = |s: &Sig| !nullable || matches!(s.recv, Some(T::Opt(_))) || matches!(&s.recv, Some(T::Var(k)) if !self.bound(k).known());
        let mut pending = None;
        for level in self.receivers(file, n) {
            let Level::Is(r) = level else { continue };
            let T::Cls(i, args) = r.bare() else { continue };
            let mut found = Vec::new();
            for (j, a, _) in self.up(i, &args).0 {
                for &m in self.cls(j).funs.get(&c.name).into_iter().flatten() {
                    found.extend(cand(m, self.sub_of(j, &a)));
                }
            }
            found.retain(|c| takes(&c.sig));
            if self.settle(file, &c.args, &mut pending, self.choose(file, n, found, &c.args, targs, Some(t))) {
                return pending.map(|h| (h, true));
            }
        }
        let kf = *self.kt_file.get(&file.path)?;
        let levels = self.kt.as_ref()?.borrow().visible(kf, &c.name);
        for level in levels {
            let mut found: Vec<Cand> = level.decls.iter().filter_map(|d| self.kt_fun.get(d)).filter_map(|&i| cand(i, Vec::new())).collect();
            found.retain(|c| takes(&c.sig));
            if self.settle(file, &c.args, &mut pending, self.choose(file, n, found, &c.args, targs, Some(t))) {
                return pending.map(|h| (h, true));
            }
            if (level.external || level.library) && !level.star {
                // imported from a library: it is the declared one, or unknown
                break;
            }
        }
        let mut found: Vec<Cand> = self.ext.get(&(f, c.name.clone())).into_iter().flatten().filter_map(|&i| cand(i, Vec::new())).collect();
        found.retain(|c| takes(&c.sig));
        let sure = self.settle(file, &c.args, &mut pending, self.choose(file, n, found, &c.args, targs, Some(t)));
        pending.map(|h| (h, sure))
    }

    /// Kotlin: the nearest function `name` declared in a block around `at` and before it.
    fn local_function<'t>(&self, file: &File, name: &str, at: Node<'t>) -> Option<Node<'t>> {
        let mut child = at;
        while let Some(x) = child.parent() {
            if matches!(x.kind(), "statements" | "control_structure_body") {
                let before: Vec<Node> = named_children(x).into_iter().take_while(|s| s.start_byte() < child.start_byte()).collect();
                if let Some(d) = before.into_iter().rev().find(|s| s.kind() == "function_declaration" && kid(*s, "simple_identifier").is_some_and(|m| file.t(m) == name)) {
                    return Some(d);
                }
            }
            if x.kind() == "function_declaration" && x.parent().is_some_and(|p| p.kind() == "statements") && kid(x, "simple_identifier").is_some_and(|m| file.t(m) == name) && x.id() != at.id() {
                return Some(x);
            }
            child = x;
        }
        None
    }

    /// C#: the static class that declares an extension method is nameable from the call (its namespace is in scope).
    pub(super) fn extension_visible(&self, file: &File, n: Node, i: usize) -> bool {
        let fun = &self.funs[i];
        if fun.id.is_none() {
            return true;
        }
        let Some(home) = self.file(&fun.path) else { return false };
        let Some(d) = decl_at(home.root(), fun.start, FUN_KINDS).and_then(|d| self.class_around(&home, d)) else { return false };
        let t = self.ty(d);
        matches!(self.named(file, n, std::slice::from_ref(&t.name), Vec::new()), T::Cls(j, _) if j == d)
    }

    /// `f(…)` in Java and C#: a local, a member of the classes around the call, a static import.
    pub(super) fn class_free(&self, file: &File, n: Node, c: &Call) -> Option<Hit> {
        let f = file.f;
        let targs = self.targs(file, c);
        let mut from = n;
        loop {
            match self.bind(file, &c.name, from) {
                Bind::Local(d) => {
                    let &i = self.fun_at.get(&(file.path.clone(), d.start_byte()))?;
                    let sig = self.sig(i)?;
                    return self.choose(file, n, vec![Cand { what: What::Fun(i), sig, sub: Vec::new(), depth: 0 }], &c.args, &targs, None).map(|x| x.0);
                }
                // a method and a variable of one name are different things in Java
                Bind::Ty(t) if f == Family::CSharp => return self.invoke(file, n, &t, c),
                Bind::Unknown if f == Family::CSharp => return None,
                Bind::Ty(_) | Bind::Unknown => {
                    // the binding does not hide a method: look from the class
                    let mut x = from;
                    while !(TYPE_KINDS.contains(&x.kind()) || anonymous_class(x)) || x.id() == from.id() {
                        x = x.parent()?;
                    }
                    match self.in_class(file, n, x, c, &targs)? {
                        Some(h) => return Some(h),
                        None => from = x,
                    }
                }
                Bind::Class(x) => match self.in_class(file, n, x, c, &targs)? {
                    Some(h) => return Some(h),
                    None => from = x,
                },
                Bind::Type(_) => return None,
                Bind::Top => break,
            }
        }
        if f == Family::CSharp {
            let within = self.class_around(file, n).and_then(|i| self.node_for(i, &file.path));
            let types = self.cs.as_ref()?.static_imports(&file.path, within)?;
            let mut cands = Vec::new();
            for ids in types {
                let i = ids.iter().find_map(|id| self.node_type.get(id).copied())?;
                // `using static` brings no extension method under its simple name
                cands.extend(self.members(&self.this_of(i), &c.name).into_iter().filter(|m| m.sig.is_static && m.depth == 0 && m.sig.recv.is_none()));
            }
            return self.choose(file, n, cands, &c.args, &targs, None).map(|x| x.0);
        }
        let h = self.head(file);
        let owner = |path: &str| -> Option<usize> {
            match self.java_full(path) {
                Some(T::Cls(i, _)) => Some(i),
                _ => None,
            }
        };
        let named: Vec<&String> = h.statics.iter().filter(|p| p.rsplit('.').next() == Some(c.name.as_str())).collect();
        let list: Vec<usize> = if named.is_empty() {
            h.statics.iter().filter_map(|p| p.strip_suffix(".*")).map(owner).collect::<Option<_>>()?
        } else {
            named.iter().map(|p| owner(p.rsplit_once('.')?.0)).collect::<Option<_>>()?
        };
        let mut cands: Vec<Cand> = list.into_iter().flat_map(|i| self.members(&self.this_of(i), &c.name)).filter(|m| m.sig.is_static).collect();
        // a name imported by itself is one of these; only when none can be seen from here does the import say it alone
        if !named.is_empty() && !cands.iter().any(|m| self.accessible(file, n, m)) {
            for m in &mut cands {
                let mut sig = (*m.sig).clone();
                (sig.private, sig.package, sig.protected) = (false, false, false);
                m.sig = Rc::new(sig);
            }
        }
        self.choose(file, n, cands, &c.args, &targs, None).map(|x| x.0)
    }

    /// The method a class around the call gives `f(…)`: Some(None) when it has no member of that name.
    pub(super) fn in_class(&self, file: &File, n: Node, x: Node, c: &Call, targs: &[T]) -> Option<Option<Hit>> {
        let i = self.type_of_decl(file, x)?;
        let t = self.this_of(i);
        // a member out of reach from here is not found by its name
        let cands: Vec<Cand> = self.members(&t, &c.name).into_iter().map(|c| if file.f == Family::CSharp { plain(c) } else { c }).filter(|c| self.accessible(file, n, c)).collect();
        if !cands.is_empty() {
            let h = self.choose_levels(file, n, cands.clone(), &c.args, targs).map(|x| x.0).or_else(|| self.eliminated(file, n, Some(i), &cands, c))?;
            return self.proven(file, &t, c, Some(&h)).then_some(Some(h));
        }
        if let Some(ty) = self.added(&t, &c.name, c.args.len()) {
            return Some(Some(self.made(&t, ty)));
        }
        if file.f == Family::CSharp {
            if let Some(ty) = self.member_field(&t, &c.name) {
                return self.invoke(file, n, &ty, c).map(Some);
            }
        }
        // a supertype that is not seen here may declare it
        if self.unseen(i, &c.name) { None } else { Some(None) }
    }

    /// `f(…)` in Kotlin: a local function or value, the implicit receivers (members, then extensions), the file's
    /// scope levels, the library.
    pub(super) fn kotlin_free(&self, file: &File, n: Node, c: &Call) -> Option<Hit> {
        let targs = self.targs(file, c);
        let upper = c.name.chars().next().is_some_and(char::is_uppercase);
        let classifier = |i: usize| self.classifier(file, n, i, c, &targs);
        let mut from = n;
        loop {
            match self.bind(file, &c.name, from) {
                Bind::Type(d) => {
                    if let Some(h) = classifier(self.type_of_decl(file, d)?) {
                        return Some(h);
                    }
                    from = d;
                }
                Bind::Local(d) => {
                    let &i = self.fun_at.get(&(file.path.clone(), d.start_byte()))?;
                    let sig = self.sig(i)?;
                    if sig.recv.is_some() {
                        // a local extension on an implicit receiver
                        for level in self.receivers(file, n) {
                            let Level::Is(t) = level else { return None };
                            if let Some((h, _)) = self.choose(file, n, vec![Cand { what: What::Fun(i), sig: sig.clone(), sub: Vec::new(), depth: 0 }], &c.args, &targs, Some(&t)) {
                                return Some(h);
                            }
                        }
                        from = d;
                        continue;
                    }
                    if let Some((h, _)) = self.choose(file, n, vec![Cand { what: What::Fun(i), sig, sub: Vec::new(), depth: 0 }], &c.args, &targs, None) {
                        return Some(h);
                    }
                    from = d;
                }
                Bind::Ty(t) => {
                    if let Some(h) = self.invoke(file, n, &t, c) {
                        return Some(h);
                    }
                    // a value that cannot be called does not hide the function
                    if self.may_be_called(&t) {
                        return None;
                    }
                    break;
                }
                Bind::Unknown => return None,
                Bind::Class(x) => from = x,
                Bind::Top => break,
            }
        }
        let mut pending = None;
        for level in self.receivers(file, n) {
            let t = match level {
                Level::Is(t) => t.bare(),
                Level::Unknown if upper => continue,
                Level::Unknown => return None,
            };
            let own = self.choose(file, n, self.members(&t, &c.name), &c.args, &targs, None);
            if own.is_some() && !self.proven(file, &t, c, own.as_ref().map(|x| &x.0)) {
                return None;
            }
            if self.settle(file, &c.args, &mut pending, own) {
                return pending;
            }
            if let Some(ty) = self.added(&t, &c.name, c.args.len()) {
                return pending.or(Some(self.made(&t, ty)));
            }
            if let Some(ty) = self.member_field(&t, &c.name) {
                match self.invoke(file, n, &ty, c) {
                    Some(h) => return Some(h),
                    None if !ty.known() => return None,
                    None => {}
                }
            }
            if let T::Cls(i, _) = &t {
                if let Some(j) = self.nested(*i, &c.name) {
                    if upper {
                        return Some(classifier(j).unwrap_or_else(|| self.ctor(file, n, j, &targs, &c.args)));
                    }
                    if let Some(h) = classifier(j) {
                        return Some(h);
                    }
                }
                if self.unseen(*i, &c.name) && !upper {
                    return None;
                }
            } else if matches!(&t, T::Ext(of, _) if self.platform(Family::Kotlin, of, &c.name)) && !upper {
                return None;
            }
            if !upper {
                if self.settle(file, &c.args, &mut pending, self.extension(file, n, &t, c, &targs, false)) {
                    return pending;
                }
            }
        }
        // a class nested in the classes around the call
        if let T::Cls(i, _) = self.named(file, n, std::slice::from_ref(&c.name), targs.clone()) {
            if self.ty(i).outer.is_some() && !self.ty(i).lib {
                if let Some(h) = classifier(i) {
                    return Some(h);
                }
            }
        }
        let kf = *self.kt_file.get(&file.path)?;
        let levels = self.kt.as_ref()?.borrow().visible(kf, &c.name);
        let mut foreign = false;
        for level in levels {
            let mut cands = Vec::new();
            let mut values = Vec::new();
            for d in &level.decls {
                if let Some(&i) = self.kt_fun.get(d) {
                    if let Some(sig) = self.sig(i).filter(|s| s.recv.is_none()) {
                        cands.push(Cand { what: What::Fun(i), sig, sub: Vec::new(), depth: 0 });
                    }
                } else if let Some(&i) = self.kt_type.get(d) {
                    cands.extend(self.ctor_cands(i, &targs));
                } else if self.top_property(*d).is_some() {
                    values.push(*d);
                } else {
                    // a type alias of a class
                    match self.named(file, n, std::slice::from_ref(&c.name), targs.clone()) {
                        T::Cls(i, args) if upper => cands.extend(self.ctor_cands(i, &args)),
                        T::Ext(..) if upper => return None,
                        _ => values.push(*d),
                    }
                }
            }
            // `C(…)` with no constructor that takes the call: `invoke` of the companion of `C`
            let companions: Vec<usize> = level.decls.iter().filter_map(|d| self.kt_type.get(d)).filter_map(|&i| if matches!(self.cls(i).kind, "object") { Some(i) } else { self.cls(i).companion }).collect();
            let found = self.choose(file, n, cands, &c.args, &targs, None)
                .or_else(|| self.choose(file, n, companions.iter().flat_map(|&j| self.members(&self.this_of(j), "invoke")).collect(), &c.args, &targs, None));
            if self.settle(file, &c.args, &mut pending, found) {
                return pending;
            }
            // a property of the same scope comes after its functions
            for d in values {
                let ty = self.top_property(d)?;
                if self.may_be_called(&ty) || !ty.known() {
                    return self.invoke(file, n, &ty, c);
                }
            }
            foreign |= level.external;
            if (level.external || level.library) && !level.star {
                break;
            }
        }
        if foreign {
            return pending;
        }
        let cands: Vec<Cand> = self.lib_top.get(&(Family::Kotlin, c.name.clone())).into_iter().flatten()
            .filter_map(|&i| Some(Cand { what: What::Fun(i), sig: self.sig(i)?, sub: Vec::new(), depth: 0 })).collect();
        self.settle(file, &c.args, &mut pending, self.choose(file, n, cands, &c.args, &targs, None));
        if pending.is_some() {
            return pending;
        }
        if upper {
            // the packages of the JDK declare no functions: `import java.io.File`, `File(…)` is a construction
            let jdk = || named_children(file.root()).into_iter().flat_map(|k| if k.kind() == "import_list" { named_children(k) } else { vec![k] })
                .filter(|k| k.kind() == "import_header").any(|k| file.t(k).trim().strip_prefix("import ").map(str::trim).is_some_and(|p| p.starts_with("java.") && p.rsplit('.').next() == Some(c.name.as_str())));
            let made = self.named(file, n, std::slice::from_ref(&c.name), targs.clone());
            if matches!(made, T::Ext(..)) && jdk() {
                return Some(Hit::Val(made));
            }
            if let T::Cls(i, _) = self.named(file, n, std::slice::from_ref(&c.name), Vec::new()) {
                if self.ty(i).lib {
                    let args = if targs.is_empty() { vec![T::Unknown; self.cls(i).keys.len()] } else { targs };
                    // `Pair(a, b)`
                    return match self.ctor(file, n, i, &args, &c.args) {
                        h @ Hit::One(_) => Some(h),
                        _ => Some(Hit::Val(T::Cls(i, args))),
                    };
                }
            }
        }
        None
    }

    /// Kotlin: a class or an object called by its name: its constructor, else the `invoke` of the object or of the companion.
    fn classifier(&self, file: &File, n: Node, i: usize, c: &Call, targs: &[T]) -> Option<Hit> {
        let k = self.cls(i);
        let object = if matches!(k.kind, "object" | "companion") { Some(i) } else { k.companion };
        self.choose(file, n, self.ctor_cands(i, targs), &c.args, &[], None)
            .or_else(|| self.choose(file, n, self.members(&self.this_of(object?), "invoke"), &c.args, targs, None)).map(|x| x.0)
    }

    /// Whether a value of this type may be called (`x(…)`): a function, or a class with a supertype not declared here.
    pub(super) fn may_be_called(&self, t: &T) -> bool {
        match t.clone().bare() {
            T::Cls(i, _) => self.up(i, &[]).0.iter().any(|(j, _, _)| !self.supers(*j).ext.is_empty()),
            T::Var(k) => match self.bound(&k) {
                T::Var(_) | T::Unknown => false,
                b => self.may_be_called(&b),
            },
            T::Tup(..) | T::Null | T::Static(_) => false,
            _ => true,
        }
    }

    pub(super) fn ctor_cands(&self, i: usize, given: &[T]) -> Vec<Cand> {
        let c = self.cls(i);
        if matches!(c.kind, "interface" | "object" | "companion") {
            return Vec::new();
        }
        let sub: Sub = c.keys.iter().cloned().zip(given.iter().cloned()).filter(|(_, t)| t.known() && !is_marker(t, FREE)).collect();
        let mut out: Vec<Cand> = c.ctors.iter().filter_map(|&f| Some(Cand { what: What::Ctor(i, Some(f)), sig: self.sig(f)?, sub: sub.clone(), depth: 0 })).collect();
        if c.primary.is_some() || out.is_empty() {
            out.push(Cand { what: What::Ctor(i, None), sig: self.primary(i), sub, depth: 0 });
        }
        out
    }

    /// Kotlin: the implicit receivers at a node, innermost first.
    pub(super) fn receivers(&self, file: &File, at: Node) -> Vec<Level> {
        let mut out = Vec::new();
        let mut child = at;
        let mut boundary = false;
        // `when (this) { is T -> … }`: the checks of the innermost receiver
        let mut facts = Vec::new();
        let mut seen = 0;
        while let Some(x) = child.parent() {
            let _ = self.binder(file, x, child, "this", at, &mut facts);
            if out.len() > seen {
                facts.clear();
            }
            seen = out.len();
            match x.kind() {
                "lambda_literal" => match self.expected(file, x) {
                    Some((Some(r), _, _)) => out.push(Level::Is(r.bare())),
                    Some((None, _, _)) => {}
                    None if self.plain_lambda(file, x) => {}
                    None => out.push(Level::Unknown),
                },
                "function_declaration" | "property_declaration" | "getter" | "setter" => {
                    // an accessor inside its property is read with it
                    let owner = match x.kind() {
                        "getter" | "setter" if x.parent().is_some_and(|p| p.kind() == "property_declaration") => None,
                        "getter" | "setter" => names::property_of(x),
                        _ => Some(x),
                    };
                    if let Some(d) = owner {
                        let kids = named_children(d);
                        let name = kids.iter().position(|k| matches!(k.kind(), "simple_identifier" | "variable_declaration")).unwrap_or(0);
                        if let Some(r) = kids[..name].iter().rev().find(|k| KT_TYPES.contains(&k.kind())) {
                            out.push(Level::Is(self.type_node(file, *r)));
                        }
                        // `context(T)`, a receiver after that of the function
                        for item in file.src.contexts.iter().filter(|c| c.declaration == d.start_byte()).flat_map(|c| &c.items).filter(|i| i.name.is_none()) {
                            let t = self.written(file, d, &item.ty);
                            out.push(if t.known() { Level::Is(t) } else { Level::Unknown });
                        }
                    }
                }
                _ if anonymous_class(x) && child.kind() == "class_body" => {
                    if let Some(i) = self.type_of_decl(file, x) {
                        out.push(Level::Is(T::Cls(i, Vec::new())));
                    }
                }
                k if TYPE_KINDS.contains(&k) => {
                    let Some(i) = self.type_of_decl(file, x) else {
                        out.push(Level::Unknown);
                        child = x;
                        continue;
                    };
                    let c = self.cls(i);
                    if !boundary || matches!(c.kind, "object" | "companion") {
                        out.push(Level::Is(self.this_of(i)));
                    }
                    let args: Vec<T> = Vec::new();
                    for (j, _, _) in self.up(i, &args).0 {
                        if let Some(k) = self.cls(j).companion {
                            out.push(Level::Is(self.this_of(k)));
                        }
                    }
                    if !c.inner {
                        boundary = true;
                    }
                }
                _ => {}
            }
            if out.len() > seen && !facts.is_empty() {
                if let Level::Is(t) = &out[seen] {
                    if let Some(t) = self.narrow(file, t.clone(), &facts) {
                        out[seen] = Level::Is(t);
                    }
                }
                facts.clear();
            }
            child = x;
        }
        out
    }

    /// Kotlin: a lambda given to `forEach`, `map`, `let`: a name every library declaration of which takes a
    /// lambda without a receiver, called on a value whose type is not known, and that no function of the repository has.
    fn plain_lambda(&self, file: &File, l: Node) -> bool {
        let mut call = l.parent();
        while let Some(x) = call.filter(|x| x.kind() != "call_expression") {
            if !matches!(x.kind(), "annotated_lambda" | "call_suffix" | "value_argument" | "value_arguments") {
                return false;
            }
            call = x.parent();
        }
        let Some(c) = call.and_then(|n| self.call(file, n)) else { return false };
        if !matches!(c.recv, R::Expr(..)) || self.funs.iter().any(|x| x.id.is_some() && x.name == c.name && (x.path.ends_with(".kt") || x.path.ends_with(".kts"))) {
            return false;
        }
        let list = self.ext.get(&(Family::Kotlin, c.name.clone()));
        let mut seen = false;
        for sig in list.into_iter().flatten().filter_map(|&i| self.sig(i)) {
            match sig.params.last().map(|p| p.ty.clone().bare()) {
                Some(T::Fun(None, ..)) => seen = true,
                Some(T::Fun(Some(_), ..)) => return false,
                _ => {}
            }
        }
        seen
    }

    // --- expected types ------------------------------------------------------------------------------------------

    /// The type the place of an expression gives it (`new(…)`, a lambda).
    pub(super) fn wanted(&self, file: &File, n: Node) -> T {
        if let Some(t) = file.trials.borrow().iter().find(|t| t.range == n.byte_range() && Self::is_lambda(n)) {
            return t.place.clone();
        }
        let mut child = n;
        loop {
            let Some(x) = child.parent() else { return T::Unknown };
            match x.kind() {
                "parenthesized_expression" | "annotated_lambda" | "prefix_expression" | "control_structure_body" | "conditional_expression" | "ternary_expression" | "if_expression" | "switch_expression_arm"
                | "call_suffix" => {
                    if x.kind() == "call_suffix" {
                        let Some(call) = x.parent() else { return T::Unknown };
                        return self.wanted_arg(file, call, n);
                    }
                    if field(x, "condition").is_some_and(|c| c.id() == child.id()) {
                        return T::Unknown;
                    }
                }
                "switch_expression" => {}
                "argument" | "value_argument" => {
                    let Some(call) = x.parent().and_then(|l| l.parent()) else { return T::Unknown };
                    let call = if call.kind() == "call_suffix" { call.parent().unwrap_or(call) } else { call };
                    return self.wanted_arg(file, call, n);
                }
                "argument_list" => {
                    let Some(call) = x.parent() else { return T::Unknown };
                    return self.wanted_arg(file, call, n);
                }
                "variable_declarator" => {
                    let Some(d) = x.parent() else { return T::Unknown };
                    let Some(t) = field(d, "type") else { return T::Unknown };
                    return if file.t(t) == "var" { T::Unknown } else { self.type_node(file, t) };
                }
                "property_declaration" if file.f == Family::Kotlin => {
                    let Some(v) = kid(x, "variable_declaration") else { return T::Unknown };
                    return named_children(v).into_iter().find(|k| KT_TYPES.contains(&k.kind())).map_or(T::Unknown, |t| self.type_node(file, t));
                }
                "property_declaration" | "cast_expression" | "indexer_declaration" => return field(x, "type").map_or(T::Unknown, |t| self.type_node(file, t)),
                "as_expression" => return named_children(x).into_iter().last().map_or(T::Unknown, |t| self.type_node(file, t)),
                "assignment_expression" if x.parent().is_some_and(|p| p.kind() == "initializer_expression") => {
                    // `new T { Member = … }`, `new T { [key] = … }`
                    let Some(l) = field(x, "left").filter(|l| l.id() != child.id()) else { return T::Unknown };
                    let made = x.parent().and_then(|p| p.parent()).map_or(T::Unknown, |c| self.ex(file, c).bare());
                    return if l.kind() == "identifier" { self.member_field(&made, file.t(l)).unwrap_or(T::Unknown) } else { self.csharp_index(&made) };
                }
                "assignment_expression" | "assignment" => {
                    let left = field(x, "left").or_else(|| named_children(x).into_iter().next());
                    return match left {
                        Some(l) if l.id() != child.id() => self.ex(file, l),
                        _ => T::Unknown,
                    };
                }
                "return_statement" | "arrow_expression_clause" | "function_body" | "jump_expression" => {
                    if x.kind() == "function_body" && !file.t(x).starts_with('=') || x.kind() == "jump_expression" && !file.t(x).starts_with("return") {
                        return T::Unknown;
                    }
                    let mut up = x.parent();
                    while let Some(d) = up {
                        if Self::is_lambda(d) {
                            return T::Unknown;
                        }
                        if FUN_KINDS.contains(&d.kind()) {
                            return match file.f {
                                Family::Kotlin => self.sig_of(file, d).ret,
                                _ => field(d, "returns").or_else(|| field(d, "type")).map_or(T::Unknown, |t| self.type_node(file, t)),
                            };
                        }
                        if matches!(d.kind(), "property_declaration" | "indexer_declaration") {
                            return match file.f {
                                Family::Kotlin => kid(d, "variable_declaration").and_then(|v| named_children(v).into_iter().find(|k| KT_TYPES.contains(&k.kind()))).map_or(T::Unknown, |t| self.type_node(file, t)),
                                _ => field(d, "type").map_or(T::Unknown, |t| self.type_node(file, t)),
                            };
                        }
                        up = d.parent();
                    }
                    return T::Unknown;
                }
                // Kotlin: the default value of a parameter
                "function_value_parameters" | "class_parameter" => {
                    let before: Vec<Node> = named_children(x).into_iter().take_while(|k| k.id() != child.id()).collect();
                    let typed = if x.kind() == "class_parameter" { before } else { before.last().filter(|p| p.kind() == "parameter").map(|p| named_children(*p)).unwrap_or_default() };
                    return typed.into_iter().rev().find(|k| KT_TYPES.contains(&k.kind())).map_or(T::Unknown, |t| self.type_node(file, t));
                }
                "expression_element" | "collection_element" => {}
                "collection_expression" => return self.element(file.f, &self.wanted(file, x)),
                "initializer_expression" | "array_initializer" => {
                    let Some(a) = x.parent() else { return T::Unknown };
                    if a.kind() == "initializer_expression" {
                        // `new T { { key, value } }`: the arguments of `Add`
                        let made = a.parent().map_or(T::Unknown, |c| self.ex(file, c).bare());
                        let j = named_children(x).iter().position(|k| k.id() == child.id()).unwrap_or(0);
                        let adds = self.members(&made, "Add");
                        return match adds.iter().filter(|c| c.sig.params.len() == named_children(x).len()).collect::<Vec<_>>().as_slice() {
                            [one] => subst(&one.sig.params[j].ty, &one.sub),
                            _ => T::Unknown,
                        };
                    }
                    if matches!(a.kind(), "object_creation_expression" | "implicit_object_creation_expression") {
                        return self.element(file.f, &self.ex(file, a));
                    }
                    if a.kind() == "array_creation_expression" {
                        return match self.ex(file, a) {
                            T::Cls(_, args) if args.len() == 1 => read(args[0].clone()),
                            _ => T::Unknown,
                        };
                    }
                    return T::Unknown;
                }
                _ => return T::Unknown,
            }
            child = x;
        }
    }

    pub(super) fn wanted_arg(&self, file: &File, call: Node, n: Node) -> T {
        // `f(x) { … }` is one call around another
        let call = match call.parent() {
            Some(p) if file.f == Family::Kotlin && call.kind() == "call_expression" && p.kind() == "call_expression" && named_children(p).first().map(|c| c.id()) == Some(call.id())
                && kid(p, "call_suffix").is_some_and(|s| named_children(s).iter().all(|c| c.kind() == "annotated_lambda")) && kid(call, "call_suffix").is_some_and(|s| kid(s, "annotated_lambda").is_none()) => p,
            _ => call,
        };
        let Some(c) = self.call(file, call) else { return T::Unknown };
        // `new D(x => …)`: the lambda has the type of the delegate
        if let (Family::CSharp, R::New(ty), 1) = (file.f, &c.recv, c.args.len()) {
            let t = ty.map_or(T::Unknown, |t| self.type_node(file, t)).bare();
            if self.function(&t).is_some() {
                return t;
            }
        }
        let Some(i) = c.args.iter().position(|a| a.node.is_some_and(|x| unwrap_arg(x).id() == unwrap_arg(n).id())) else { return T::Unknown };
        let of = |k: &Cand| -> T {
            let fills = self.fills(file.f, &k.sig, &c.args);
            let fill = fills.iter().find(|w| w.pairs.iter().all(|(j, p)| self.fit_arg(file, &c.args[*j], &subst(p, &k.sub), true) != Fit::No)).or(fills.first());
            // a parameter of the method nothing decides yet is not known where the lambda is read
            let mut sub = k.sub.clone();
            sub.extend(k.sig.keys.iter().filter(|x| !k.sub.iter().any(|(y, _)| y == *x)).map(|x| (x.clone(), T::Unknown)));
            fill.and_then(|w| w.pairs.iter().find(|(j, _)| *j == i)).map_or(T::Unknown, |(_, p)| subst(p, &sub))
        };
        match self.hit(file, call) {
            Hit::One(k) => of(&k),
            Hit::Many(ks) => {
                let mut all = ks.iter().map(of);
                let first = all.next().unwrap_or(T::Unknown);
                if all.all(|t| t == first) { first } else { T::Unknown }
            }
            _ => T::Unknown,
        }
    }

    /// The receiver, the parameters and the result the place of a lambda gives it.
    pub(super) fn expected(&self, file: &File, l: Node) -> Option<(Option<T>, Vec<T>, T)> {
        self.guard(3, l.id(), None, || self.function(&self.wanted(file, l)))
    }

    pub(super) fn lambda_result(&self, file: &File, l: Node) -> T {
        match file.f {
            Family::Kotlin => {
                if l.kind() == "anonymous_function" {
                    let s = self.sig_like(file, l);
                    return s;
                }
                kid(l, "statements").and_then(|s| named_children(s).into_iter().rfind(|c| !c.is_extra())).map_or(T::Unknown, |e| self.ex(file, e))
            }
            _ => {
                let Some(body) = field(l, "body").or_else(|| kid(l, "block")) else { return T::Unknown };
                if body.kind() != "block" {
                    return self.ex(file, body);
                }
                self.join(file, self.returns(body).into_iter().map(|r| named_children(r).into_iter().next().map_or(T::Unknown, |e| self.ex(file, e))).collect())
            }
        }
    }

    pub(super) fn sig_like(&self, file: &File, l: Node) -> T {
        if let Some(t) = named_children(l).into_iter().skip_while(|k| k.kind() != "function_value_parameters").find(|k| KT_TYPES.contains(&k.kind())) {
            return self.type_node(file, t);
        }
        kid(l, "function_body").filter(|b| file.t(*b).starts_with('=')).and_then(|b| named_children(b).into_iter().next()).map_or(T::Unknown, |e| self.ex(file, e))
    }

    /// The type of an expression that never gives a value: a `throw`, a Kotlin function that returns `Nothing`.
    pub(super) fn nothing(&self, t: &T) -> bool {
        match t {
            T::Ext(n, _) => n == NOTHING,
            T::Cls(i, _) => self.ty(*i).lib && self.ty(*i).f == Family::Kotlin && self.ty(*i).name == "Nothing",
            _ => false,
        }
    }

    /// The common type of alternatives.
    pub(super) fn join(&self, file: &File, types: Vec<T>) -> T {
        let types: Vec<T> = types.iter().map(settled).collect();
        let nothing = |t: &T| self.nothing(t);
        let mut null = false;
        let mut out: Option<T> = None;
        for t in types {
            if nothing(&t) {
                continue;
            }
            if matches!(t, T::Null) {
                null = true;
                continue;
            }
            if !t.known() {
                return T::Unknown;
            }
            null |= matches!(t, T::Opt(_));
            let t = t.bare();
            out = Some(match out {
                None => t,
                Some(o) if o == t => o,
                Some(o) if self.fit(file.f, &t, &o, true) == Fit::Yes => o,
                Some(o) if self.fit(file.f, &o, &t, true) == Fit::Yes => t,
                _ => return T::Unknown,
            });
        }
        match out {
            None if null => T::Null,
            None => T::ext(NOTHING),
            Some(t) if null && file.f == Family::Kotlin => T::Opt(Box::new(t)),
            Some(t) => t,
        }
    }

    // --- results -------------------------------------------------------------------------------------------------

    pub(super) fn result(&self, file: &File, n: Node, h: &Hit) -> T {
        match h {
            Hit::Val(t) | Hit::Made(_, t) => t.clone(),
            Hit::No => T::Unknown,
            Hit::One(c) => self.result_of(file, n, c),
            Hit::Many(cs) => {
                let mut all = cs.iter().map(|c| self.result_of(file, n, c));
                let first = all.next().unwrap_or(T::Unknown);
                if all.all(|t| t == first) { first } else { T::Unknown }
            }
        }
    }

    pub(super) fn result_of(&self, file: &File, n: Node, c: &Cand) -> T {
        let mut sub = c.sub.clone();
        let keys = self.open_keys(c);
        if !keys.is_empty() {
            if let Some(call) = self.call(file, n) {
                for fill in self.fills(file.f, &c.sig, &call.args).into_iter().take(1) {
                    for (i, p) in fill.pairs {
                        let Some(l) = call.args[i].node.map(unwrap_arg) else { continue };
                        let Some((_, _, r)) = self.function(&subst(&p, &sub)) else { continue };
                        if !mentions(&r, &keys) {
                            continue;
                        }
                        // an `async` lambda gives the task of its value
                        let r = if Self::is_async(file, l) { self.awaited(&r).unwrap_or(T::Unknown) } else { r };
                        let given = if Self::is_lambda(l) { self.lambda_result(file, l) } else { self.reference_result(file, l) };
                        self.unify(file.f, &r, &given, &keys, &mut sub);
                    }
                }
            }
        }
        // what the call infers (no type arguments written) its place may widen
        let inferred = file.f != Family::CSharp && match n.kind() {
            "object_creation_expression" => field(n, "type").is_some_and(|t| file.t(t).ends_with("<>")),
            _ => self.call(file, n).is_some_and(|c| c.targs.is_empty()),
        };
        let some = |t: &T| if inferred && t.known() && !matches!(t, T::Ext(n, _) if n.starts_with('#')) { marker(SOME, vec![t.clone()]) } else { t.clone() };
        let t = match &c.what {
            What::Ctor(i, _) => {
                let args = self.cls(*i).keys.iter().map(|k| sub.iter().find(|(x, _)| x == k).map_or_else(|| marker(FREE, Vec::new()), |(_, t)| some(t))).collect();
                return T::Cls(*i, args);
            }
            What::Fun(f) => match c.sig.infer {
                Some(range) => self.value_at(&self.funs[*f].path, range),
                None => c.sig.ret.clone(),
            },
        };
        for (k, t) in &mut sub {
            if c.sig.keys.contains(k) {
                *t = some(t);
            }
        }
        // what the call leaves open its place decides
        // (a lambda whose result is not known gives it: then it is not known either; C# asks the arguments alone)
        let ignorant = |k: &String| file.f == Family::CSharp || c.sig.params.iter().any(|p| self.function(&p.ty).is_some_and(|(_, _, r)| mentions(&r, std::slice::from_ref(k))));
        let left: Sub = c.sig.keys.iter().filter(|k| !sub.iter().any(|(x, _)| x == *k)).map(|k| (k.clone(), if ignorant(k) { T::Unknown } else { marker(FREE, Vec::new()) })).collect();
        subst(&subst(&t, &sub), &left)
    }

    /// The result of a method reference used as a function (`Node::child`), when one method has that name.
    pub(super) fn reference_result(&self, file: &File, l: Node) -> T {
        if !matches!(l.kind(), "method_reference" | "callable_reference") {
            return T::Unknown;
        }
        let kids: Vec<Node> = named_children(l);
        let (Some(first), Some(last)) = (kids.first(), kids.last()) else { return T::Unknown };
        if first.id() == last.id() {
            return T::Unknown;
        }
        let owner = match self.ex(file, *first) {
            T::Static(i) => self.this_of(i),
            T::Unknown => self.type_node(file, *first),
            t => t,
        };
        let members = self.members(&owner, file.t(*last));
        match members.as_slice() {
            [c] if c.sig.keys.is_empty() => subst(&c.sig.ret, &c.sub),
            _ => T::Unknown,
        }
    }

    /// The type of the expression written at a range of a file.
    pub(super) fn value_at(&self, path: &str, range: (usize, usize)) -> T {
        let Some(file) = self.file(path) else { return T::Unknown };
        let Some(n) = file.root().descendant_for_byte_range(range.0, range.1) else { return T::Unknown };
        settled(&self.ex(&file, n))
    }

    // --- fields --------------------------------------------------------------------------------------------------

    pub(super) fn field_value(&self, fd: &Field, owner: usize) -> T {
        if fd.constant {
            return T::Cls(owner, Vec::new());
        }
        let Some(file) = self.file(&fd.path) else { return T::Unknown };
        if let Some((s, e)) = fd.ty {
            let t = file.root().descendant_for_byte_range(s, e).map_or(T::Unknown, |n| self.type_node(&file, n));
            return if fd.array { self.array(Family::Java, t) } else { t };
        }
        let Some((s, e)) = fd.init else { return T::Unknown };
        let t = settled(&self.guard(4, s ^ (owner << 24), T::Unknown, || file.root().descendant_for_byte_range(s, e).map_or(T::Unknown, |n| self.ex(&file, n))));
        if fd.delegate {
            // `by lazy { … }`: the value of the delegate
            return match &t {
                T::Cls(i, a) if self.ty(*i).name == "Lazy" && a.len() == 1 => read(a[0].clone()),
                _ => T::Unknown,
            };
        }
        if fd.array { self.array(Family::Java, t) } else { t }
    }

    /// The type of the field or property `name` of a type; Some(Unknown) when it is declared untyped.
    pub(super) fn member_field(&self, t: &T, name: &str) -> Option<T> {
        match t {
            T::Opt(t) => self.member_field(t, name),
            T::Var(k) => self.bounds_of(k).iter().filter(|b| !matches!(b, T::Var(_))).find_map(|b| self.member_field(b, name)),
            T::Tup(parts, names) => {
                let i = names.iter().position(|n| n == name && !n.is_empty()).or_else(|| name.strip_prefix("Item").and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)))?;
                parts.get(i).cloned()
            }
            T::Cls(i, args) => {
                for (j, a, _) in self.up(*i, args).0 {
                    if let Some(list) = self.cls(j).fields.get(name) {
                        let list: Vec<&Field> = list.iter().filter(|x| x.recv.is_none()).collect();
                        match list.as_slice() {
                            [] => {}
                            [one] => return Some(subst(&self.field_value(one, j), &self.sub_of(j, &a))),
                            many if self.ty(j).nodes.len() > 1 => {
                                // `expect val` and its `actual` ones
                                let mut all = many.iter().map(|x| self.field_value(x, j)).filter(T::known);
                                let first = all.next().unwrap_or(T::Unknown);
                                return Some(if all.all(|t| t == first) { subst(&first, &self.sub_of(j, &a)) } else { T::Unknown });
                            }
                            _ => return Some(T::Unknown),
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// `t.name`, extension properties included.
    pub(super) fn field(&self, file: &File, _at: Node, t: &T, name: &str) -> Option<T> {
        if let Some(found) = self.member_field(t, name) {
            return Some(found);
        }
        if file.f != Family::Kotlin {
            return None;
        }
        if let T::Cls(i, a) = t {
            if self.ty(*i).lib && self.ty(*i).name == "KClass" && matches!(name, "java" | "javaObjectType") {
                return Some(self.lib_type(Family::Kotlin, "Class", a.clone()));
            }
            if self.ty(*i).lib && self.ty(*i).name == "Class" && name == "kotlin" {
                return Some(self.lib_type(Family::Kotlin, "KClass", a.clone()));
            }
        }
        if name == "javaClass" {
            return Some(self.lib_type(Family::Kotlin, "Class", vec![t.clone()]));
        }
        let kf = *self.kt_file.get(&file.path)?;
        let levels = self.kt.as_ref()?.borrow().visible(kf, name);
        for level in levels {
            let mut found = Vec::new();
            for d in level.decls {
                let Some((fd, recv)) = self.top_field(d) else { continue };
                let Some(recv) = recv else { continue };
                if self.fit(Family::Kotlin, t, &recv, true) != Fit::No {
                    found.push(fd);
                }
            }
            match found.as_slice() {
                [] => {}
                [one] => return Some(self.field_value(one, 0)),
                _ => return Some(T::Unknown),
            }
        }
        None
    }

    /// The top-level property `d` of a Kotlin file and its extension receiver.
    pub(super) fn top_field(&self, d: (usize, usize)) -> Option<(Field, Option<T>)> {
        let (path, start) = {
            let kt = self.kt.as_ref()?.borrow();
            let decl = &kt.decls(d.0)[d.1];
            if decl.kind != "property" {
                return None;
            }
            (kt.path(d.0).to_owned(), decl.start)
        };
        let file = self.file(&path)?;
        let n = decl_at(file.root(), start, &["property_declaration"])?;
        let (_, fd) = self.kotlin_property(&file, n)?;
        let recv = fd.recv.and_then(|(s, e)| file.root().descendant_for_byte_range(s, e)).map(|r| self.type_node(&file, r));
        Some((fd, recv))
    }

    pub(super) fn top_property(&self, d: (usize, usize)) -> Option<T> {
        let (fd, recv) = self.top_field(d)?;
        recv.is_none().then(|| self.field_value(&fd, 0))
    }

    /// The `j`-th component of a value taken apart.
    pub(super) fn component(&self, file: &File, t: &T, j: usize) -> T {
        match t.clone().bare() {
            T::Tup(parts, _) => parts.get(j).cloned().unwrap_or(T::Unknown),
            T::Cls(i, args) => {
                let c = self.cls(i);
                let sub = self.sub_of(i, &args);
                if file.f == Family::CSharp {
                    if self.ty(i).name == "KeyValuePair" {
                        return args.get(j).cloned().map_or(T::Unknown, read);
                    }
                    let found: Vec<Cand> = self.members(&T::Cls(i, args.clone()), "Deconstruct").into_iter().filter(|c| c.sig.params.len() > j).collect();
                    if let [one] = found.as_slice() {
                        return subst(&one.sig.params[j].ty, &one.sub);
                    }
                    if !found.is_empty() {
                        return T::Unknown;
                    }
                }
                if file.f == Family::Kotlin {
                    let name = format!("component{}", j + 1);
                    if let [one] = self.members(&T::Cls(i, args.clone()), &name).as_slice() {
                        return subst(&subst(&one.sig.ret, &one.sub), &left_open(&one.sig.keys, &one.sub));
                    }
                    if c.primary.is_none() || self.ty(i).lib {
                        for &m in self.ext.get(&(Family::Kotlin, name)).into_iter().flatten() {
                            let Some(sig) = self.sig(m) else { continue };
                            let mut sub = Vec::new();
                            if let Some(r) = &sig.recv {
                                if self.fit(Family::Kotlin, t, r, true) == Fit::Yes {
                                    self.unify(Family::Kotlin, r, t, &sig.keys, &mut sub);
                                    return subst(&subst(&sig.ret, &sub), &left_open(&sig.keys, &sub));
                                }
                            }
                        }
                        return T::Unknown;
                    }
                }
                if c.primary.is_some() {
                    return self.primary(i).params.get(j).map_or(T::Unknown, |p| subst(&p.ty, &sub));
                }
                T::Unknown
            }
            _ => T::Unknown,
        }
    }

    /// What iterating a value yields.
    pub(super) fn element(&self, f: Family, t: &T) -> T {
        let t = t.clone().bare();
        let names: &[&str] = match f {
            Family::Java => &["ArrayOf", "Iterable"],
            Family::CSharp => &["ArrayOf", "IEnumerable", "Span", "ReadOnlySpan"],
            _ => &["Array", "Iterable", "Sequence", "Iterator"],
        };
        for name in names {
            if let Some(&j) = self.lib.get(&(f, (*name).to_owned(), usize::from(f == Family::CSharp))) {
                if let Some(a) = self.view(&t, j) {
                    return a.first().cloned().map_or(T::Unknown, read);
                }
            }
        }
        if f == Family::Kotlin {
            if let Some(&m) = self.lib.get(&(f, "Map".to_owned(), 0)) {
                if let Some(a) = self.view(&t, m) {
                    return self.map_entry(a);
                }
            }
        }
        T::Unknown
    }

    pub(super) fn map_entry(&self, args: Vec<T>) -> T {
        self.lib_type(Family::Kotlin, "Entry", args)
    }
}

/// C#: an extension method called as the static method it is.
fn plain(mut c: Cand) -> Cand {
    if let Some(t) = &c.sig.recv {
        let mut sig = (*c.sig).clone();
        sig.params.insert(0, Param { name: String::new(), ty: t.clone(), default: false, vararg: false });
        sig.recv = None;
        c.sig = Rc::new(sig);
    }
    c
}

pub(super) fn interface_name(name: &str) -> bool {
    let simple = name.rsplit('.').next().unwrap_or(name);
    let mut c = simple.chars();
    c.next() == Some('I') && c.next().is_some_and(char::is_uppercase)
}

/// The type parameters nothing gave a type: the place of the call decides them.
pub(super) fn left_open(keys: &[String], sub: &Sub) -> Sub {
    keys.iter().filter(|k| !sub.iter().any(|(x, _)| x == *k)).map(|k| (k.clone(), marker(FREE, Vec::new()))).collect()
}

/// Whether the end of a block may never be reached (a `throw`, a loop).
fn endless(block: Node) -> bool {
    let mut stack = named_children(block);
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "throw_statement" | "while_statement" | "for_statement" | "do_statement" | "goto_statement" | "throw_expression") {
            return true;
        }
        if !World::is_lambda(n) && n.kind() != "local_function_statement" {
            stack.extend(named_children(n));
        }
    }
    false
}

/// A type whose open parameters are not known yet.
fn closed(t: &T) -> T {
    let mut keys = Vec::new();
    loose_keys(t, &mut keys);
    replace(t, &keys.into_iter().map(|k| (k, T::Unknown)).collect())
}

fn loose_keys(t: &T, out: &mut Vec<String>) {
    match t {
        T::Var(k) if k.starts_with(LOOSE) => out.push(k.clone()),
        T::Cls(_, a) | T::Ext(_, a) | T::Tup(a, _) => a.iter().for_each(|x| loose_keys(x, out)),
        T::Fun(r, p, x) => {
            r.iter().for_each(|r| loose_keys(r, out));
            p.iter().for_each(|x| loose_keys(x, out));
            loose_keys(x, out);
        }
        T::Opt(t) => loose_keys(t, out),
        _ => {}
    }
}

/// Which of two parameter types as declared is the more specific: a type parameter is less so than anything else.
fn specific(a: &T, b: &T) -> std::cmp::Ordering {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let all = |x: &[T], y: &[T]| -> std::cmp::Ordering {
        let list: Vec<_> = x.iter().zip(y).map(|(p, q)| specific(p, q)).collect();
        match (list.contains(&Greater), list.contains(&Less)) {
            (true, false) => Greater,
            (false, true) => Less,
            _ => Equal,
        }
    };
    match (a, b) {
        (T::Var(_), T::Var(_)) => Equal,
        (T::Var(_), _) => Less,
        (_, T::Var(_)) => Greater,
        (T::Cls(i, x), T::Cls(j, y)) if i == j => all(x, y),
        (T::Ext(n, x), T::Ext(m, y)) if n == m => all(x, y),
        (T::Fun(_, x, r), T::Fun(_, y, s)) if x.len() == y.len() => all(&[x.clone(), vec![(**r).clone()]].concat(), &[y.clone(), vec![(**s).clone()]].concat()),
        (T::Opt(x), T::Opt(y)) => specific(x, y),
        _ => Equal,
    }
}

pub(super) fn mentions(t: &T, keys: &[String]) -> bool {
    match t {
        T::Var(k) => keys.contains(k),
        T::Cls(_, a) | T::Ext(_, a) | T::Tup(a, _) => a.iter().any(|x| mentions(x, keys)),
        T::Fun(r, p, x) => r.as_ref().is_some_and(|r| mentions(r, keys)) || p.iter().any(|x| mentions(x, keys)) || mentions(x, keys),
        T::Opt(t) => mentions(t, keys),
        _ => false,
    }
}

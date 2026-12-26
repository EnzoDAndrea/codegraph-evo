// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the type of a C++ expression and the function a call selects, with the
//! template arguments of `cpp_instances.rs`. Used where the plain reading (`cpp_receiver_expr.rs`) leaves a call open.
//!
//! The choice among overloads follows the language: a candidate that takes the number of arguments, whose parameters the arguments
//! convert to, no worse than any other for each argument and better for one; then a function before a template, then the more
//! specialized template. What the sources do not say makes a rank a range, and a choice that depends on it is not made.

use codegraph::NodeId;
use serde_json::Value;

use super::instances::{self, balanced, bare_path, built_in, iterator_element, library_parts, parent_of, parts, split_top, standard_element, unsure, Arg, Env, Kind, Param, Scope, Types};
use super::{plain_name, ObjectCv};

/// The type of an expression in the absolute form (no reference); what is not known of its `const` and of its value category is None.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Val {
    pub t: String,
    pub sure_const: bool,
    pub lvalue: Option<bool>,
    /// an array (`"text"`, `char (&s)[N]`), which `t` shows as the pointer it becomes
    pub array: bool,
}

impl Val {
    fn new(t: impl Into<String>, lvalue: Option<bool>) -> Self {
        Val { t: t.into(), sure_const: true, lvalue, array: false }
    }

    /// Whether the object itself is `const`: None when it is not known.
    fn constant(&self) -> Option<bool> {
        let shape = parts(&self.t)?;
        (self.sure_const || shape.constant).then_some(shape.constant && shape.pointers == 0)
    }

    fn with_const(mut self, constant: bool) -> Self {
        if constant {
            if let Some(mut shape) = parts(&self.t).filter(|s| s.pointers == 0) {
                shape.constant = true;
                self.t = shape.text();
            }
        }
        self
    }

    fn without_const(mut self) -> Self {
        if let Some(mut shape) = parts(&self.t).filter(|s| s.pointers == 0 && s.constant) {
            shape.constant = false;
            self.t = shape.text();
        }
        self.sure_const = true;
        self
    }
}

/// A function that a call may select.
#[derive(Clone)]
pub(super) struct Candidate {
    pub id: NodeId,
    /// where its types are read: its class, with arguments, or its namespace
    pub scope: Scope,
    pub params: Vec<String>,
    pub required: usize,
    pub variadic: bool,
    pub template: Vec<Param>,
    pub constrained: bool,
    /// `template <> …`
    pub special: bool,
    pub fixed: bool,
    pub tail: String,
    pub member: bool,
    /// only some of its parameters are here (`f(a, rest...)`)
    pub cut: bool,
}

/// The function a call selects, with what its template parameters stand for.
pub(super) struct Chosen {
    pub candidate: Candidate,
    pub env: Env,
}

/// the function a call of the source chooses.
pub(super) type Picked = Chosen;

/// The conversion of an argument: the best and the worst it may be.
type Rank = (u8, u8);
/// The rank `r` compared with the parameter of another function, one of the two taken by value.
fn by_value(r: u8) -> u8 {
    if r < NONE { r & !BINDING } else { r }
}
const EXACT: u8 = 0;
/// a reference that binds worse (`const T&` against `T&&` for a value); counts between two references only
const BINDING: u8 = 1;
/// `T*` to `const T*`
const QUALIFIED: u8 = 2;
const PROMOTION: u8 = 16;
/// and two for each step up to a base
const CONVERSION: u8 = 32;
const TO_VOID: u8 = 60;
const TO_BOOL: u8 = 62;
const USER: u8 = 64;
const ELLIPSIS: u8 = 80;
const NONE: u8 = 250;

pub(super) struct Reader<'a> {
    pub types: Types<'a>,
    pub class: Option<NodeId>,
    /// the scope of the caller: its class with its own parameters, or its namespace
    pub scope: Scope,
    pub cv: ObjectCv,
    pub plain: &'a super::receiver_expr::TypeContext<'a>,
    /// what the parameters of the lambdas being called stand for, by the place of each
    bound: std::cell::RefCell<Vec<(u64, Vec<Option<Val>>)>>,
    /// the file and the lines (of the function, of the expression) the names are read at
    place: (String, i64, i64),
    /// the function the last call read chose
    picked: std::cell::RefCell<Option<Chosen>>,
}

/// The written result of a function declaration `… name(…)`: also after `->`.
fn written_result(signature: &str, name: &str) -> Option<String> {
    let at = signature.find(&format!("{name}(")).map(|i| i + name.len()).or_else(|| signature.find('('))?;
    let (mut depth, mut end) = (0i32, None);
    for (i, c) in signature[at..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    // (`operator()(…)`)
                    if signature[at + i + 1..].starts_with('(') {
                        continue;
                    }
                    end = Some(at + i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let tail = &signature[end?..];
    let head = tail.split(['{', ';']).next().unwrap_or("");
    let written = match head.split_once("->") {
        Some((_, result)) => Some(result.split(" requires").next().unwrap_or(result).trim().to_owned()).filter(|r| !r.is_empty()),
        None => super::signature_return(signature, name),
    }?;
    // (`PUBLIC(Status) check(int x)`: a macro around the type)
    match written.split_once('(') {
        Some((word, rest)) if written.ends_with(')') && !word.is_empty() && word != "decltype" && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !rest.contains('(') => {
            Some(rest.trim_end_matches(')').trim().to_owned())
        }
        _ => Some(written),
    }
}

impl<'a> Reader<'a> {
    pub fn new(types: Types<'a>, class: Option<NodeId>, start: &str, cv: ObjectCv, plain: &'a super::receiver_expr::TypeContext<'a>) -> Self {
        let scope = class.and_then(|c| types.own_scope(c)).unwrap_or_else(|| Scope { path: if start.is_empty() { String::new() } else { format!("::{start}") }, env: Vec::new() });
        Reader { types, class, scope, cv, plain, bound: Default::default(), place: (plain.path.to_owned(), plain.begin, plain.line), picked: Default::default() }
    }

    /// the reader of the body of an instance: `scope` binds the parameters of the template.
    pub fn of_instance(types: Types<'a>, class: Option<NodeId>, scope: Scope, cv: ObjectCv, plain: &'a super::receiver_expr::TypeContext<'a>) -> Self {
        Reader { types, class, scope, cv, plain, bound: Default::default(), place: (plain.path.to_owned(), plain.begin, plain.line), picked: Default::default() }
    }

    /// What the call `site` calls, and the choice it comes from. `instance`: read with the trees written for the instances.
    pub fn site_targets(&self, site: &Value, instance: bool) -> Option<(Vec<NodeId>, Option<Chosen>)> {
        let whole;
        let site = if instance && site["instance"].is_object() {
            let mut own = site.clone();
            for (k, v) in site["instance"].as_object().into_iter().flatten() {
                own[k.as_str()] = v.clone();
            }
            whole = own;
            &whole
        } else {
            site
        };
        self.picked.borrow_mut().take();
        let callee = site["callee"].as_str()?;
        let member = site["receiverExpr"].is_object();
        if !member && callee.contains(['.', '-']) {
            return None;
        }
        let targets = if member { self.member_target(site) } else { self.free_target(site) }?;
        Some((targets, self.picked.borrow_mut().take()))
    }

    fn canonical(&self, written: &str) -> Option<String> {
        // `decltype(layer)::hash(…)` with `layer` a name of the class
        if let Some((name, rest)) = written.trim().strip_prefix("decltype(").and_then(|r| r.split_once(')')) {
            let name = name.trim().trim_start_matches("this->");
            if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                let v = self.member_or_variable(name)?.without_const();
                return self.types.canonical(&format!("{}{rest}", v.t), &self.scope, 0);
            }
        }
        self.types.canonical(written, &self.scope, 0)
    }

    /// The object `written` (a type perhaps with a reference) designates.
    fn value(&self, t: String, sure_const: bool) -> Option<Val> {
        let mut shape = parts(&t).filter(|_| !t.ends_with(')'));
        let lvalue = shape.as_ref().map(|s| s.reference == "&");
        let t = match &mut shape {
            Some(s) => {
                s.reference = "";
                s.text()
            }
            None => t,
        };
        (t != "void" && t != "?").then_some(Val { t, sure_const, lvalue, array: false })
    }

    /// What `*x` and `x->` reach.
    pub fn pointee(&self, v: &Val, depth: usize) -> Option<Val> {
        let shape = parts(&v.t)?;
        if shape.pointers > 0 {
            let mut inner = shape;
            inner.pointers -= 1;
            return Some(Val { t: inner.text(), sure_const: v.sure_const, lvalue: Some(true), array: false });
        }
        if let Some(element) = iterator_element(&shape.base) {
            return self.value(element, true).map(|v| Val { lvalue: Some(true), ..v });
        }
        if let Some((name, args)) = library_parts(&shape.base).filter(|_| !shape.base.starts_with("::")) {
            let holds = |constant: bool| {
                let inner = args.first()?.trim_end_matches("[]").to_owned();
                Some(Val::new(inner, Some(true)).with_const(constant && shape.constant))
            };
            return match name.as_str() {
                "std::unique_ptr" | "std::shared_ptr" | "QPointer" | "QSharedPointer" | "QScopedPointer" | "std::experimental::propagate_const" => holds(false),
                "std::optional" | "std::expected" | "tl::expected" | "absl::StatusOr" | "absl::optional" | "boost::optional" => holds(true),
                _ => None,
            };
        }
        if depth > 6 {
            return None;
        }
        self.operator_result(v, "operator*", &[], depth)
    }

    /// The object `e->` designates: through the `operator->` of classes, one after the other.
    fn arrow(&self, v: &Val, depth: usize) -> Option<Val> {
        let mut at = v.clone();
        for step in 0..6 {
            let shape = parts(&at.t)?;
            if shape.pointers == 1 {
                return self.pointee(&at, depth);
            }
            if shape.pointers > 1 {
                return None;
            }
            if !shape.base.starts_with("::") {
                return self.pointee(&at, depth);
            }
            at = self.operator_result(&at, "operator->", &[], depth + step)?;
        }
        None
    }

    /// `struct Nodes : std::vector<Node>`: the object as one of its base of the library, the only one it has.
    fn as_library(&self, v: &Val) -> Option<Val> {
        let shape = parts(&v.t).filter(|s| s.pointers == 0 && s.base.starts_with("::"))?;
        let mut found: Vec<String> = Vec::new();
        let mut pending = vec![shape.base];
        for _ in 0..32 {
            let Some(t) = pending.pop() else { break };
            for base in self.types.bases(&t, 0) {
                match base? {
                    b if b.starts_with("std::") => found.push(b),
                    b if b.starts_with("::") => pending.push(b),
                    _ => return None,
                }
            }
        }
        let [one] = &found[..] else { return None };
        Some(Val { t: one.clone(), ..v.clone() }.with_const(shape.constant))
    }

    /// The element of a range `for`.
    fn element(&self, v: &Val, depth: usize) -> Option<Val> {
        if let Some(found) = standard_element(&v.t) {
            return self.value(found, v.sure_const).map(|v| Val { lvalue: Some(true), ..v });
        }
        if let Some(found) = self.as_library(v).and_then(|v| standard_element(&v.t)) {
            return self.value(found, v.sure_const).map(|v| Val { lvalue: Some(true), ..v });
        }
        let begin = self.member_call(v, "begin", &[], None, depth + 1).or_else(|| self.free_call("begin", &[Some(v.clone())], None, depth + 1))?;
        self.pointee(&begin, depth + 1)
    }

    /// The component `at` of a pair, a tuple, an array, a variant, a class with public data.
    fn component(&self, v: &Val, at: usize) -> Option<Val> {
        let shape = parts(&v.t).filter(|s| s.pointers == 0)?;
        if shape.base.starts_with("::") {
            let here = self.types.instance(&shape.base)?;
            let index = &self.types.members.index;
            let fields: Vec<&instances::Field> = index.fields.get(&here.class)?.iter().filter(|f| !f.fixed).collect();
            // (the fields in the order of their lines)
            if !index.classes.get(&here.class)?.bases.is_empty() || fields.windows(2).any(|w| w[0].line == w[1].line) {
                return None;
            }
            let t = self.types.canonical(&fields.get(at)?.written, &Scope { path: shape.base.clone(), env: Vec::new() }, 0)?;
            return self.value(t, v.sure_const).map(|x| Val { lvalue: Some(true), ..x }.with_const(shape.constant));
        }
        let (name, args) = library_parts(&shape.base)?;
        let t = match name.as_str() {
            "std::pair" | "std::tuple" | "std::variant" => args.get(at)?,
            "std::array" => args.first()?,
            _ => return None,
        };
        let reference = parts(t).is_some_and(|p| !p.reference.is_empty());
        self.value(t.clone(), v.sure_const).map(|x| Val { lvalue: Some(true), ..x }.with_const(shape.constant && !reference))
    }

    /// The candidates `name` of the class `path` (and of the bases that give it).
    fn member_candidates(&self, path: &str, name: &str) -> Option<Vec<Candidate>> {
        let owners = self.types.declaring(path, name, 0).ok()?;
        let mut out = Vec::new();
        for owner in owners {
            let here = self.types.instance(&owner)?;
            for id in self.types.members.index.functions.get(&here.class).into_iter().flatten() {
                if self.types.function_name(*id).as_deref() == Some(name) {
                    out.push(self.candidate(*id, Scope { path: owner.clone(), env: Vec::new() }, true)?);
                }
            }
        }
        Some(out)
    }

    fn candidate(&self, id: NodeId, scope: Scope, member: bool) -> Option<Candidate> {
        let p = &self.types.graph.get_node(id).ok()?.properties;
        let (params, required, variadic) = match (super::arity(p), p.get_string("cpp_parameter_signature").and_then(|s| s.strip_prefix('('))) {
            // (`const Rest&...` stays, the `...` of C is only `variadic`)
            (Some((_, required, variadic)), Some(list)) => {
                (split_top(&list[..list.rfind(')')?], ',').into_iter().filter(|t| !t.is_empty() && t != "..." && t != "void").collect::<Vec<String>>(), required, variadic)
            }
            // (a prototype: its parameters are in its text)
            _ => super::receiver_expr::written_parameters(p.get_string("signature")?, &self.types.function_name(id)?, &|t: &str| t.to_owned())?,
        };
        let mut template = instances::parameters(p.get_string_list_compat("cpp_template_parameters"));
        // `void f(const auto& x, std::integral auto... n)`: a parameter of the template for each `auto`
        let mut asked = false;
        let params: Vec<String> = params.into_iter().enumerate().map(|(i, param)| {
            let Some(at) = param.split_inclusive(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).scan(0, |at, w| { let from = *at; *at += w.len(); Some((from, w)) })
                .find(|(_, w)| w.trim_end_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) == "auto").map(|(at, _)| at) else { return param };
            let (before, after) = (param[..at].trim(), &param[at + 4..]);
            if before.contains(['<', '(']) && !before.ends_with('>') || after.contains('(') {
                return param;
            }
            let constant = before.split_whitespace().any(|w| w == "const") || after.trim_start().starts_with("const");
            asked |= !matches!(before, "" | "const");
            let after = after.trim_start().trim_start_matches("const");
            template.push(Param { kind: instances::Kind::Type, pack: after.ends_with("..."), name: format!("auto#{i}"), default: String::new() });
            format!("{}auto#{i}{after}", if constant { "const " } else { "" })
        }).collect();
        let signature = p.get_string("cpp_template_signature").unwrap_or("");
        let head = p.get_string("signature").unwrap_or("").split('(').next().unwrap_or("").to_owned();
        let tail = p.get_string("cpp_parameter_signature").and_then(|s| s.rsplit_once(')')).map_or("", |(_, t)| t);
        // (`requires`, `enable_if`, a concept in the place of `typename`)
        // (`auto f(F& f) -> decltype(f.set(true))`: only for what has `set`)
        let whole = p.get_string("signature").unwrap_or("");
        let constrained = asked || !template.is_empty() && whole.split("->").skip(1).any(|r| r.trim_start().starts_with("decltype(") || r.trim_start().starts_with("void_t<")) || signature.contains("requires") || signature.contains("enable_if") || head.contains("enable_if") || p.get_string("signature").is_some_and(|s| s.contains("enable_if") || s.contains(" requires"))
            || p.get_string_list_compat("cpp_template_parameters").unwrap_or_default().iter().any(|w| {
                let of = w.rsplit('|').next().unwrap_or("");
                // (`typename = typename Convert<T>::type`: only for what has it)
                w.contains("enable_if") || instances::library_concept(of) || w.starts_with("type||") && w.split('|').nth(2).is_some_and(|d| d.starts_with("typename ") && d.contains("::") && d.contains('<')) || w.starts_with("value") && !of.is_empty() && built_in(of).is_none() && !of.contains("size_t") && !of.starts_with("auto") && self.types.canonical(of, &scope, 0).is_none()
            });
        Some(Candidate {
            id, params, required, variadic, template, constrained,
            special: signature.starts_with("template<>") && !member,
            fixed: p.get_bool("is_static") == Some(true) || head.split_whitespace().any(|w| w == "static"),
            tail: tail.split("requires").next().unwrap_or("").trim().to_owned(),
            scope, member, cut: false,
        })
    }

    /// The result of the function chosen, with its parameters replaced.
    fn result(&self, chosen: &Chosen, args: &[Value], depth: usize) -> Option<Val> {
        let c = &chosen.candidate;
        let p = &self.types.graph.get_node(c.id).ok()?.properties;
        let name = self.types.function_name(c.id)?;
        // `cache.read([&](const Model& m) { … })`: what the callable given returns
        if let Some(position) = p.get_int("cpp_returns_call_of") {
            let given = args.get(usize::try_from(position).ok()?)?;
            let given = if given["k"] == "auto" { &given["e"] } else { given };
            return self.called(given, depth + 1);
        }
        let written = written_result(p.get_string("signature")?, &name)?;
        let mut scope = c.scope.clone();
        scope.env.extend(chosen.env.iter().cloned());
        let words: Vec<&str> = written.split_whitespace().filter(|w| !matches!(*w, "constexpr" | "inline" | "static" | "virtual" | "friend" | "explicit" | "const")).collect();
        if matches!(words.join(" ").trim_end_matches(['&', ' ', '*']), "auto" | "decltype(auto)") || written.trim_start().starts_with("decltype(") {
            let Some((t, at)) = self.types.members.auto_return(c.id) else {
                return self.deduced(c, &scope, depth);
            };
            let t = self.types.canonical(&t, &Scope { path: if at.is_empty() { String::new() } else { format!("::{at}") }, env: Vec::new() }, 0)?;
            return Some(Val { t: parts(&t)?.text(), sure_const: false, lvalue: None, array: false });
        }
        self.value(self.types.canonical(&written, &scope, 0)?, true)
    }

    /// The type the `return` statements of a function template with a deduced result give, its parameters standing for what this call
    /// gives them.
    fn deduced(&self, c: &Candidate, scope: &Scope, depth: usize) -> Option<Val> {
        if depth > 8 {
            return None;
        }
        let p = &self.types.graph.get_node(c.id).ok()?.properties;
        let exprs: Vec<Value> = serde_json::from_str(p.get_string("cpp_return_exprs")?).ok()?;
        let line = p.get_int("line_end").unwrap_or(i64::MAX);
        let types = Types { view: instances::View { lines: (p.get_int("line_start").unwrap_or(0), line), ..self.types.view }, ..self.types };
        let class = c.member.then(|| types.instance(&c.scope.path).map(|i| i.class)).flatten();
        let inner = Reader { types, class, scope: scope.clone(), cv: ObjectCv::caller(p), plain: self.plain, bound: Default::default(), place: (p.get_string("path").unwrap_or("").to_owned(), p.get_int("line_start").unwrap_or(0), line), picked: Default::default() };
        let all: Vec<Val> = exprs.iter().map(|e| inner.eval(e, depth + 2)).collect::<Option<_>>()?;
        let first = all.first()?.clone();
        let plain = |v: &Val| v.clone().without_const().t;
        all.iter().all(|v| plain(v) == plain(&first)).then(|| Val { t: plain(&first), sure_const: true, lvalue: Some(false), array: false })
    }

    /// The type a call of the member `name` on `object` gives.
    fn member_call(&self, object: &Val, name: &str, args: &[Option<Val>], site: Option<&Value>, depth: usize) -> Option<Val> {
        if depth > 14 {
            return None;
        }
        let shape = parts(&object.t).filter(|s| s.pointers == 0)?;
        if !shape.base.starts_with("::") {
            return self.library_member(object, name, args.len());
        }
        let given = site.and_then(|s| s["args"].as_array()).cloned().unwrap_or_default();
        let explicit = self.explicit(site.map_or(&Value::Null, |s| &s["targs"]));
        let Some(candidates) = self.member_candidates(&shape.base, name) else {
            return self.library_member(&self.as_library(object)?, name, args.len());
        };
        if candidates.is_empty() {
            if let Some(found) = self.as_library(object).and_then(|v| self.library_member(&v, name, args.len())) {
                return Some(found);
            }
            // (a data member that is called)
            let field = self.field(object, name)?;
            return self.call_value(&field, args, depth + 1);
        }
        match self.choose(&candidates, args, explicit.as_deref(), Some(object)) {
            Ok(chosen) => self.result(&chosen, &given, depth),
            // every overload that may be meant gives one type
            Err(left) => {
                let all: Vec<Val> = left.iter().map(|c| self.result(c, &given, depth)).collect::<Option<_>>()?;
                let first = all.first()?.clone();
                let plain = |v: &Val| v.clone().without_const().t;
                if !all.iter().all(|v| plain(v) == plain(&first)) {
                    return None;
                }
                let same = all.iter().all(|v| v.t == first.t);
                Some(Val { t: if same { first.t.clone() } else { plain(&first) }, sure_const: same && first.sure_const, lvalue: all.iter().all(|v| v.lvalue == first.lvalue).then_some(first.lvalue).flatten(), array: false })
            }
        }
    }

    fn explicit(&self, targs: &Value) -> Option<Vec<String>> {
        let written: Vec<&str> = targs.as_array()?.iter().map(Value::as_str).collect::<Option<_>>()?;
        Some(self.types.arguments(&written.join(","), &self.scope, 0))
    }

    /// The type of the data member `name` of `object`.
    fn field(&self, object: &Val, name: &str) -> Option<Val> {
        let shape = parts(&object.t).filter(|s| s.pointers == 0)?;
        if !shape.base.starts_with("::") {
            if let Some((base, _)) = library_parts(&shape.base) {
                if base == "std::pair" {
                    return self.component(object, match name { "first" => 0, "second" => 1, _ => return None });
                }
            }
            return crate::watcher::cpp_library::field(&shape.base, name).map(|t| Val::new(t, Some(true)));
        }
        let owners = self.types.declaring(&shape.base, name, 0).unwrap_or_default();
        let [owner] = &owners[..] else { return self.as_library(object).filter(|_| owners.is_empty()).and_then(|v| self.field(&v, name)) };
        let here = self.types.instance(owner)?;
        let found: Vec<&instances::Field> = self.types.members.index.fields.get(&here.class)?.iter().filter(|f| f.name == name).collect();
        let first = found.first()?;
        if found.iter().any(|f| f.written != first.written) {
            return None;
        }
        let t = self.types.canonical(&first.written, &Scope { path: owner.clone(), env: Vec::new() }, 0)?;
        let reference = parts(&t).is_some_and(|p| !p.reference.is_empty()) || t.ends_with(')');
        let v = self.value(t, object.sure_const || reference)?;
        Some(Val { lvalue: Some(true), ..v }.with_const(shape.constant && !reference && !first.fixed && !first.mutable))
    }

    /// The result of calling a value: a `std::function`, a pointer to function, an object with `operator()`.
    fn call_value(&self, v: &Val, args: &[Option<Val>], depth: usize) -> Option<Val> {
        let t = v.t.trim_start_matches("const ");
        let signature = library_parts(t).filter(|(name, _)| matches!(name.as_str(), "std::function" | "std::move_only_function" | "absl::AnyInvocable" | "std::packaged_task")).and_then(|(_, args)| args.first().cloned())
            .or_else(|| t.ends_with(')').then(|| t.to_owned()));
        if let Some(signature) = signature {
            return self.value(split_result(&signature)?.to_owned(), true);
        }
        self.operator_result(v, "operator()", args, depth)
    }

    /// What the callable tree `e` (a lambda, a value) gives when it is called.
    fn called(&self, e: &Value, depth: usize) -> Option<Val> {
        if e["k"] != "callable" {
            let v = self.eval(e, depth + 1)?;
            return self.call_value(&v, &[], depth + 1);
        }
        if let Some(written) = e["t"].as_str() {
            return self.value(self.canonical(written)?, true);
        }
        self.returned(e, &[], depth)
    }

    /// What the `return` statements of the lambda `e` give with these arguments.
    fn returned(&self, e: &Value, args: &[Option<Val>], depth: usize) -> Option<Val> {
        let of = e["l"].as_u64();
        if let Some(l) = of {
            self.bound.borrow_mut().push((l, args.to_vec()));
        }
        let all: Option<Vec<Val>> = e["returns"].as_array().and_then(|all| all.iter().map(|r| self.eval(r, depth + 1)).collect());
        if of.is_some() {
            self.bound.borrow_mut().pop();
        }
        let all = all?;
        let first = all.first()?.clone().without_const();
        all.iter().all(|v| v.clone().without_const().t == first.t).then_some(Val { lvalue: Some(false), ..first })
    }

    /// The result of the operator `op` of the class of `v`, or of a free one for `v` and `rest`.
    fn operator_result(&self, v: &Val, op: &str, rest: &[Option<Val>], depth: usize) -> Option<Val> {
        if depth > 14 {
            return None;
        }
        let chosen = self.operator(v, op, rest);
        // (overloads that differ in the argument alone: `registers[name]`, `registers[letter]`)
        if let Err(left) = &chosen {
            let all: Vec<Val> = left.iter().map(|c| self.result(c, &[], depth + 1)).collect::<Option<_>>()?;
            let first = all.first()?.clone();
            return all.iter().all(|v| *v == first).then_some(first);
        }
        let chosen = chosen.ok();
        let chosen = chosen??;
        self.result(&chosen, &[], depth + 1)
    }

    /// The user's operator `op` for `v` (and `rest`): Ok(None) when there is none; Err: not known, the ones that may be meant.
    fn operator(&self, v: &Val, op: &str, rest: &[Option<Val>]) -> Result<Option<Chosen>, Vec<Chosen>> {
        let own = |v: &Val| parts(&v.t).filter(|s| s.pointers == 0 && s.base.starts_with("::")).map(|s| s.base);
        let mut candidates: Vec<(Candidate, bool)> = Vec::new();
        let class = own(v).filter(|t| self.types.instance(t).is_some());
        let mut open = false;
        if let Some(class) = &class {
            match self.types.declaring(class, op, 0) {
                Ok(_) => candidates.extend(self.member_candidates(class, op).ok_or_else(Vec::new)?.into_iter().map(|c| (c, true))),
                Err(()) => open = true,
            }
        }
        // the free operators seen from the site and those of the namespaces of the operands
        if !matches!(op, "operator()" | "operator[]" | "operator->" | "operator=") {
            let mut spaces: Vec<String> = instances::levels_of(&self.scope.path);
            for t in std::iter::once(own(v)).chain(rest.iter().map(|r| r.as_ref().and_then(own))).flatten() {
                spaces.extend(self.associated(&t));
            }
            for (space, id) in self.types.members.index.operators.get(op).into_iter().flatten() {
                let seen = self.types.graph.get_node(*id).ok().and_then(|n| n.properties.get_string("path").map(|p| self.types.view.visible.contains(p))).unwrap_or(false);
                if seen && spaces.contains(space) {
                    let scope = Scope { path: if space.is_empty() { String::new() } else { format!("::{space}") }, env: Vec::new() };
                    candidates.push((self.candidate(*id, scope, false).ok_or_else(Vec::new)?, false));
                }
            }
            // `friend T operator+(T, T)` in the body of the class of an operand, or of a base of it
            let mut pending: Vec<String> = std::iter::once(own(v)).chain(rest.iter().map(|r| r.as_ref().and_then(own))).flatten().collect();
            let mut met: Vec<String> = Vec::new();
            while let Some(t) = pending.pop() {
                if met.contains(&t) || met.len() > 32 {
                    continue;
                }
                if let Some(here) = self.types.instance(&t) {
                    for (_, id) in self.types.members.index.friends.get(&here.class).into_iter().flatten().filter(|(name, _)| name == op) {
                        candidates.push((self.candidate(*id, Scope { path: t.clone(), env: Vec::new() }, false).ok_or_else(Vec::new)?, false));
                    }
                }
                pending.extend(self.types.bases(&t, 0).into_iter().flatten().filter(|b| b.starts_with("::")));
                met.push(t);
            }
        }
        let n = rest.len();
        candidates.retain(|(c, member)| c.required <= n + usize::from(!member) && (c.params.len() >= n + usize::from(!member) || c.variadic));
        if candidates.is_empty() {
            return if open { Err(Vec::new()) } else { Ok(None) };
        }
        // a member takes the left operand as its object
        let mut together: Vec<Candidate> = Vec::new();
        for (mut c, member) in candidates {
            if member {
                let shown = c.scope.path.clone();
                c.params.insert(0, match c.tail.as_str() {
                    t if t.starts_with("const") => format!("const {shown}&"),
                    "&&" => format!("{shown}&&"),
                    // (a value is an object too: `it->` on what `operator->` returned)
                    "" if v.lvalue == Some(false) => format!("{shown}&&"),
                    _ => format!("{shown}&"),
                });
                c.required += 1;
                c.tail = "object".to_owned();
            }
            together.push(c);
        }
        let mut args = vec![Some(Val { lvalue: v.lvalue.or(Some(true)), ..v.clone() })];
        args.extend(rest.iter().cloned());
        match self.choose(&together, &args, None, None) {
            Ok(chosen) => Ok(Some(chosen)),
            Err(left) if left.is_empty() && !open => Ok(None),
            Err(left) => Err(if open { Vec::new() } else { left }),
        }
    }

    /// The namespaces a call with an argument of the class `t` also looks in.
    fn associated(&self, t: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut pending = vec![t.to_owned()];
        let mut seen = std::collections::HashSet::new();
        while let Some(t) = pending.pop() {
            let Some(base) = parts(&t).map(|p| p.base).filter(|b| b.starts_with("::")) else { continue };
            if !seen.insert(base.clone()) || seen.len() > 32 {
                continue;
            }
            // (the innermost namespace around the class)
            let mut around = parent_of(&base);
            while !around.is_empty() && self.types.instance(&around).is_some() {
                around = parent_of(&around);
            }
            out.push(bare_path(&around));
            pending.extend(self.types.bases(&base, 0).into_iter().flatten());
            if let Some((_, args)) = library_parts(&base) {
                pending.extend(args);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The members of the library types this reader follows.
    fn library_member(&self, object: &Val, name: &str, n: usize) -> Option<Val> {
        let shape = parts(&object.t)?;
        let made = |t: String| self.value(t, true).map(|v| Val { lvalue: Some(false), ..v });
        let held = |t: Option<String>| t.and_then(|t| self.value(t, object.sure_const)).map(|v| Val { lvalue: Some(true), ..v });
        let Some((base, args)) = library_parts(&shape.base) else {
            return crate::watcher::cpp_library::member(&shape.base, name, n).and_then(|t| self.canonical(t)).and_then(made);
        };
        let plain = instances::Parts { constant: false, ..shape.clone() }.text();
        let whole = if shape.constant { format!("const {plain}") } else { plain.clone() };
        let element = standard_element(&object.t);
        let first = args.first().cloned();
        let with_const = |t: Option<String>| t.map(|t| Val::new(t, None).with_const(shape.constant).t);
        let pair_map = element.as_deref().is_some_and(|e| e.trim_start_matches("const ").starts_with("std::pair<")) && args.len() > 1;
        match name {
            "find" | "begin" | "end" | "lower_bound" | "upper_bound" | "rbegin" | "rend" if element.is_some() => made(format!("std::__iterator<{whole}>")),
            "cbegin" | "cend" | "crbegin" | "crend" if element.is_some() => made(format!("std::__iterator<const {plain}>")),
            "erase" if element.is_some() => made(format!("std::__iterator<{plain}>")),
            "insert" | "emplace" | "try_emplace" | "insert_or_assign" if element.is_some() => {
                let iterator = format!("std::__iterator<{plain}>");
                let unique = base.ends_with("map") && !base.contains("multi") || matches!(base.as_str(), "std::set" | "std::unordered_set");
                // (with a hint, or in a sequence: the iterator)
                match (unique, name, n) {
                    (true, "insert", 1) | (true, "emplace" | "try_emplace" | "insert_or_assign", _) => made(format!("std::pair<{iterator},bool>")),
                    (false, ..) => made(iterator),
                    _ => None,
                }
            }
            "at" if pair_map => held(with_const(args.get(1).cloned())),
            "front" | "back" | "at" | "top" if element.is_some() && !pair_map => held(element),
            "emplace_back" | "emplace_front" if element.is_some() => held(element),
            "data" if element.is_some() => made(format!("{}*", element?)),
            "get" | "release" if matches!(base.as_str(), "std::unique_ptr" | "std::shared_ptr" | "QPointer" | "QSharedPointer" | "QScopedPointer") => made(format!("{}*", first?.trim_end_matches("[]"))),
            "data" if matches!(base.as_str(), "QPointer" | "QSharedPointer" | "QScopedPointer") => made(format!("{}*", first?)),
            "lock" if base == "std::weak_ptr" => made(format!("std::shared_ptr<{}>", first?)),
            "get" if base == "std::reference_wrapper" => held(first),
            "get" if matches!(base.as_str(), "std::future" | "std::shared_future") => made(first?),
            "get_future" if matches!(base.as_str(), "std::promise" | "std::packaged_task") => made(format!("std::future<{}>", if base == "std::promise" { first? } else { split_result(&first?)?.to_owned() })),
            "value" if matches!(base.as_str(), "std::optional" | "std::expected" | "tl::expected" | "absl::StatusOr" | "absl::optional" | "boost::optional") => held(with_const(first)),
            "value_or" if matches!(base.as_str(), "std::optional" | "std::expected" | "tl::expected" | "absl::optional" | "boost::optional") => made(first?),
            "error" if matches!(base.as_str(), "std::expected" | "tl::expected") => held(with_const(args.get(1).cloned())),
            "load" | "exchange" if base == "std::atomic" => made(first?),
            "subspan" | "first" | "last" if base == "std::span" => made(plain),
            "base" if base == "std::__iterator" => made(plain),
            "size" | "count" if element.is_some() => made("uint64_t".to_owned()),
            "empty" | "contains" | "has_value" => made("bool".to_owned()),
            _ => None,
        }
    }

    /// The types of the arguments of a site or of a call in an expression.
    pub fn arguments(&self, written: &Value, exprs: &Value, values: &str, n: usize, depth: usize) -> Vec<Option<Val>> {
        (0..n).map(|i| {
            let mut found = exprs.get(i).filter(|e| e.is_object()).and_then(|e| self.eval(e, depth + 1));
            if found.is_none() {
                found = written.get(i).and_then(Value::as_str).and_then(|t| self.written_argument(t));
            }
            let mut found = found?;
            if let Some(e) = exprs.get(i) {
                let literal = e["k"] == "type" && e["ptr"] == 0 && e.get("c").is_none() && e["t"].as_str().is_some_and(|t| t.starts_with("const char") && t.ends_with('*'));
                found.array = literal || e["arr"] == true;
                if e["arr"] == true {
                    found.sure_const = true;
                }
            }
            match values.chars().nth(i) {
                Some('l' | 'c') => found.lvalue = Some(true),
                Some('r') => found.lvalue = Some(false),
                _ => {}
            }
            Some(found)
        }).collect()
    }

    fn written_argument(&self, t: &str) -> Option<Val> {
        match t {
            "?" => None,
            "this*" => Some(Val { t: format!("{}*", self.this()?), sure_const: false, lvalue: Some(false), array: false }),
            _ if t.starts_with("field:") => self.member_or_variable(&t["field:".len()..]),
            // (the crate drops the `const` it saw)
            _ => self.value(self.canonical(t)?, built_in(t.trim_start_matches("const ").trim_end_matches('*')).is_some() && !t.ends_with('*') || t.starts_with("const ")),
        }
    }

    fn this(&self) -> Option<String> {
        self.class?;
        Some(self.scope.path.clone())
    }

    /// A name the caller does not declare: a data member of its class (or of a class around it), then a variable or an enumerator.
    fn member_or_variable(&self, name: &str) -> Option<Val> {
        // `d` after `LIB_D(Widget);`
        let (path, begin, line) = &self.place;
        if let Some(local) = self.types.members.macro_locals.get(path).into_iter().flatten().filter(|l| l.name == name && l.lines.0 >= *begin && l.lines.0 <= *line && l.lines.1 >= *line).max_by_key(|l| l.lines.0) {
            // (a variable is not read through itself)
            return (local.value["e"]["name"] != name).then(|| self.eval(&local.value, 4)).flatten();
        }
        let mut level = self.scope.path.clone();
        let mut first = true;
        while !level.is_empty() && self.types.instance(&level).is_some() {
            match self.types.declaring(&level, name, 0) {
                Ok(found) if !found.is_empty() => {
                    let object = Val { t: level.clone(), sure_const: !matches!(self.cv, ObjectCv::Unknown | ObjectCv::Unsupported) || !first, lvalue: Some(true), array: false };
                    let found = self.field(&object.with_const(self.cv == ObjectCv::Const && first), name);
                    // (an enumerator of the class)
                    return found.or_else(|| self.enumerator(&format!("{}::{name}", bare_path(&level))));
                }
                Ok(_) => {}
                Err(()) => return None,
            }
            level = parent_of(&level);
            first = false;
        }
        self.variable(name)
    }

    fn enumerator(&self, key: &str) -> Option<Val> {
        let [one] = &self.types.members.enumerators.get(key)?[..] else { return None };
        Some(Val::new(format!("::{one}"), Some(false)))
    }

    fn variable(&self, name: &str) -> Option<Val> {
        // `C::field`, `C<T>::field`: a static data member; `Color::Red`
        if let Some((of, leaf)) = split_scope(name) {
            if let Some(t) = self.canonical(&of) {
                if self.types.members.enum_nodes.contains_key(&bare_path(&t)) {
                    return Some(Val::new(t, Some(false)));
                }
                if self.types.instance(&t).is_some() {
                    return self.field(&Val::new(t.clone(), Some(true)), &leaf).or_else(|| self.enumerator(&format!("{}::{leaf}", bare_path(&t))));
                }
            }
        }
        if name.contains('<') {
            return None;
        }
        let (written, at) = self.types.members.variable(name, self.plain)?;
        let t = self.types.canonical(&written, &Scope { path: if at.is_empty() { String::new() } else { format!("::{at}") }, env: Vec::new() }, 0)?;
        // (the graph keeps the variable's type without its `const`)
        let sure = self.types.members.enum_nodes.contains_key(&bare_path(&t));
        let leaf = name.rsplit("::").next().unwrap_or(name);
        let written = self.types.members.index.constants.get(&if at.is_empty() { leaf.to_owned() } else { format!("{at}::{leaf}") }).copied().filter(|_| !sure);
        let v = self.value(t, sure).map(|v| Val { lvalue: Some(!sure), ..v })?;
        Some(match written { Some(constant) => Val { sure_const: true, ..v }.with_const(constant), None => v })
    }

    /// The type of the expression `e`, in the absolute form.
    pub fn eval(&self, e: &Value, depth: usize) -> Option<Val> {
        if depth > 14 {
            return None;
        }
        let next = |x: &Value| self.eval(x, depth + 1);
        match e["k"].as_str()? {
            "type" => {
                let written = e["w"].as_str().or_else(|| e["t"].as_str())?;
                let stars = "*".repeat(e["ptr"].as_u64()? as usize);
                let t = self.canonical(&format!("{written}{stars}"))?;
                // `View view{a, b};`
                let t = match e["init"].as_array() {
                    Some(init) if stars.is_empty() => {
                        let args: Vec<Option<Val>> = init.iter().map(|x| next(x)).collect();
                        self.class_arguments(&t, &args).unwrap_or(t)
                    }
                    // (`Bits bits;`: every parameter has a default)
                    None if e["c"].is_boolean() && stars.is_empty() && !written.contains('<') => self.class_arguments(&t, &[]).unwrap_or(t),
                    _ => t,
                };
                let v = self.value(t, e["c"].is_boolean() || e["w"].is_string() || written.starts_with("const ") || built_in(written).is_some())?;
                let v = if e["c"].is_boolean() { Val { lvalue: Some(e["tmp"] != true), ..v } } else { v };
                // (`const T* p`: what `p` reaches is `const`)
                if e["c"] == true && !v.t.starts_with("const ") {
                    let mut shape = parts(&v.t)?;
                    shape.constant = true;
                    return Some(Val { t: shape.text(), ..v });
                }
                Some(v)
            }
            "auto" => {
                let v = next(&e["e"])?;
                let pointers = parts(&v.t).map_or(0, |p| p.pointers);
                if e["ptr"].as_u64().unwrap_or(0) as usize > pointers {
                    return None;
                }
                let v = if e["r"] == true { v } else { v.without_const() };
                // `const auto* p`: what it points to
                if pointers == 1 && e["ptr"].as_u64() == Some(1) && e["c"] == true {
                    let shape = instances::Parts { constant: true, ..parts(&v.t)? };
                    return Some(Val { t: shape.text(), sure_const: true, lvalue: Some(true), array: false });
                }
                Some(Val { lvalue: Some(true), ..v }.with_const(e["c"] == true))
            }
            "address" => {
                let v = next(&e["e"])?;
                let mut shape = parts(&v.t)?;
                shape.pointers += 1;
                Some(Val { t: shape.text(), sure_const: v.sure_const, lvalue: Some(false), array: false })
            }
            "list" => None,
            "elem" => {
                let v = if e["e"]["k"] == "list" {
                    next(&e["e"]["e"])?
                } else {
                    let range = next(&e["e"])?;
                    if e["e"]["arr"] == true { self.pointee(&range, depth)? } else { self.element(&range, depth)? }
                };
                let v = if e["r"] == true { v } else { v.without_const() };
                Some(Val { lvalue: Some(true), ..v }.with_const(e["c"] == true))
            }
            "key" | "mapped" => {
                let range = next(&e["e"])?;
                self.component(&self.element(&range, depth)?, usize::from(e["k"] == "mapped"))
            }
            "component" => self.component(&next(&e["e"])?, e["at"].as_u64()? as usize),
            "either" => {
                let null = |x: &Value| x["k"] == "null";
                if null(&e["a"]) || null(&e["b"]) {
                    return next(if null(&e["a"]) { &e["b"] } else { &e["a"] });
                }
                let (a, b) = (next(&e["a"])?, next(&e["b"])?);
                if a.t == b.t {
                    return Some(Val { lvalue: (a.lvalue == b.lvalue).then_some(a.lvalue).flatten(), sure_const: a.sure_const && b.sure_const, t: a.t, array: false });
                }
                let (x, y) = (a.clone().without_const(), b.clone().without_const());
                if x.t == y.t {
                    return Some(Val { t: x.t, sure_const: false, lvalue: None, array: false });
                }
                // (two classes, one derived from the other)
                let (p, q) = (parts(&a.t)?, parts(&b.t)?);
                if p.pointers == q.pointers && p.base.starts_with("::") && q.base.starts_with("::") {
                    if self.types.derives(&p.base, &q.base, 0) {
                        return Some(b);
                    }
                    if self.types.derives(&q.base, &p.base, 0) {
                        return Some(a);
                    }
                }
                if p.pointers + q.pointers == 0 {
                    return usual(&p.base, &q.base).map(|t| Val::new(t, Some(false)));
                }
                None
            }
            "index" => {
                let v = next(&e["e"])?;
                let shape = parts(&v.t)?;
                if shape.pointers > 0 {
                    return self.pointee(&v, depth);
                }
                if shape.base.starts_with("::") {
                    return self.operator_result(&v, "operator[]", &[None], depth).or_else(|| {
                        let v = self.as_library(&v)?;
                        self.library_member(&v, "at", 1).or_else(|| self.library_member(&v, "front", 0))
                    });
                }
                if matches!(shape.base.as_str(), "std::string" | "std::string_view") {
                    return Some(Val::new("char", Some(true)));
                }
                if let Some(found) = iterator_element(&shape.base) {
                    return self.value(found, true).map(|v| Val { lvalue: Some(true), ..v });
                }
                let (_, args) = library_parts(&shape.base)?;
                let element = standard_element(&v.t);
                match element {
                    Some(t) if t.trim_start_matches("const ").starts_with("std::pair<") && args.len() > 1 => Some(Val::new(args.get(1)?.clone(), Some(true)).with_const(shape.constant)),
                    Some(t) => self.value(t, v.sure_const).map(|v| Val { lvalue: Some(true), ..v }),
                    None => self.pointee(&v, depth),
                }
            }
            "deref" => self.pointee(&next(&e["e"])?, depth),
            "const" => next(&e["e"]).map(|v| v.with_const(true)),
            "null" => Some(Val::new("nullptr_t", Some(false))),
            "callable" => Some(Val::new("callable", Some(false))),
            // (`&ns::f` is a function)
            "memptr" => {
                let (of, _) = split_scope(e["name"].as_str()?)?;
                let member = !self.types.is_namespace(&of, &self.scope);
                Some(Val::new(if member { "memptr" } else { "callable" }, Some(false)))
            }
            "invoke" => {
                let callable = if e["e"]["k"] == "auto" { &e["e"]["e"] } else { &e["e"] };
                if callable["k"] == "callable" {
                    return self.called(callable, depth);
                }
                let n = e["n"].as_u64()? as usize;
                self.call_value(&next(&e["e"])?, &vec![None; n], depth)
            }
            "unary" => {
                let op = e["op"].as_str()?;
                let Some(v) = next(&e["e"]) else { return (op == "operator!").then(|| Val::new("bool", Some(false))) };
                self.unary(&v, op, depth)
            }
            "operator" => {
                let op = e["op"].as_str()?;
                let v = next(&e["e"])?;
                if op == "operator|" {
                    if let Some(found) = self.piped(&v, &e["r"], depth) {
                        return found;
                    }
                }
                let right = next(&e["r"]);
                self.binary(&v, op, right, depth)
            }
            "literal" => {
                let op = e["op"].as_str()?;
                let mut spaces = instances::levels_of(&self.scope.path);
                spaces.extend(self.plain.directives.nominated(self.plain.visible, self.plain.path, &bare_path(&self.scope.path), self.plain.line, "").flatten().unwrap_or_default().into_iter().map(|(_, n)| n));
                let known = self.types.members.index.operators.get(op)?;
                // (`using namespace lib::literals;` in a block: the suffix is the same wherever it comes from)
                let near = known.iter().any(|(space, _)| spaces.contains(space));
                let seen = |id: &NodeId| self.types.graph.get_node(*id).is_ok_and(|n| n.properties.get_string("path").is_some_and(|f| self.types.view.visible.contains(f)));
                let all: Vec<Val> = known.iter().filter(|(space, id)| if near { spaces.contains(space) } else { seen(id) })
                    .map(|(space, id)| self.result(&Chosen { candidate: self.candidate(*id, Scope { path: if space.is_empty() { String::new() } else { format!("::{space}") }, env: Vec::new() }, false)?, env: Vec::new() }, &[], depth)).collect::<Option<_>>()?;
                let first = all.first()?.clone();
                all.iter().all(|v| v.t == first.t).then_some(first)
            }
            "after" => next(&e["e"]).map(|v| Val { lvalue: Some(false), ..v }),
            "assign" => {
                let v = next(&e["e"])?;
                Some(Val { lvalue: Some(true), ..v })
            }
            "await" => {
                let v = next(&e["e"])?;
                self.member_call(&v, "await_resume", &[], None, depth)
            }
            "this" => Some(Val { t: format!("{}{}*", if self.cv == ObjectCv::Const { "const " } else { "" }, self.this()?), sure_const: matches!(self.cv, ObjectCv::Const | ObjectCv::Plain), lvalue: Some(false), array: false }),
            "member" => self.member_or_variable(e["name"].as_str()?)
                .or_else(|| crate::watcher::cpp_library::object(e["name"].as_str()?).map(|t| Val::new(t, Some(true)))),
            "global" => self.variable(e["name"].as_str()?),
            "field" => {
                let v = next(&e["e"])?;
                let object = if e["arrow"].as_bool()? { self.arrow(&v, depth)? } else { v };
                self.field(&object, e["name"].as_str()?)
            }
            "call" => {
                let v = next(&e["e"])?;
                let object = if e["arrow"].as_bool()? { self.arrow(&v, depth)? } else { v };
                let n = e["n"].as_u64()? as usize;
                let args = self.arguments(&e["types"], &e["args"], "", n, depth);
                self.member_call(&object, e["name"].as_str()?, &args, Some(e), depth)
            }
            "free" | "scoped" => {
                let n = e["n"].as_u64()? as usize;
                let args = self.arguments(&e["types"], &e["args"], "", n, depth);
                self.free_call(e["f"].as_str()?, &args, Some(e), depth)
            }
            "std" => self.library_call(e, depth),
            "param" => {
                let bound = self.bound.borrow();
                let (_, args) = bound.iter().rev().find(|(l, _)| Some(*l) == e["l"].as_u64())?;
                args.get(e["at"].as_u64()? as usize)?.clone()
            }
            "given" => self.given_to_lambda(e, depth),
            "calls" => {
                let all: Vec<Val> = e["all"].as_array()?.iter().map(|x| next(x)).collect::<Option<_>>()?;
                let first = all.first()?.clone();
                let plain = |v: &Val| v.clone().without_const().t;
                all.iter().all(|v| plain(v) == plain(&first)).then(|| if all.iter().all(|v| v.t == first.t) { first.clone() } else { Val { sure_const: false, t: plain(&first), ..first.clone() } })
            }
            _ => None,
        }
    }

    fn unary(&self, v: &Val, op: &str, depth: usize) -> Option<Val> {
        let shape = parts(&v.t)?;
        if shape.pointers == 0 && shape.base.starts_with("::") {
            match self.operator(v, op, &[]).ok()? {
                Some(chosen) => return self.result(&chosen, &[], depth),
                None if op == "operator!" => return Some(Val::new("bool", Some(false))),
                None => {}
            }
            // (an enumeration without scope is a number)
            let name = bare_path(&shape.base);
            return (self.types.members.enums.get(&name) == Some(&false)).then(|| Val::new("int", Some(false)));
        }
        if op == "operator!" {
            return Some(Val::new("bool", Some(false)));
        }
        if shape.pointers > 0 {
            return None;
        }
        usual(&shape.base, "int").map(|t| Val::new(t, Some(false)))
    }

    fn binary(&self, v: &Val, op: &str, right: Option<Val>, depth: usize) -> Option<Val> {
        let shape = parts(&v.t)?;
        let user = |v: &Val| parts(&v.t).is_some_and(|s| s.pointers == 0 && s.base.starts_with("::"));
        if user(v) || right.as_ref().is_some_and(user) {
            match self.operator(v, op, &[right.clone()]) {
                Ok(Some(chosen)) => return self.result(&chosen, &[], depth),
                Ok(None) => {}
                Err(_) => return self.operator_result(v, op, &[right.clone()], depth),
            }
        }
        let other = right.as_ref().and_then(|r| parts(&r.t));
        let text = |s: &instances::Parts| s.pointers == 0 && s.base == "std::string";
        if op == "operator+" && (text(&shape) || other.as_ref().is_some_and(text)) {
            return Some(Val::new("std::string", Some(false)));
        }
        // an iterator or a pointer and a number, two pointers
        if shape.pointers > 0 || shape.base.starts_with("std::__iterator<") {
            let reach = |s: &instances::Parts| s.pointers > 0 || s.base.starts_with("std::__iterator<");
            return match op {
                "operator+" if other.as_ref().is_some_and(|s| s.pointers == 0 && (built_in(&s.base).is_some() || self.types.members.enums.contains_key(&bare_path(&s.base)))) => Some(Val { lvalue: Some(false), ..v.clone() }),
                "operator-" if other.as_ref().is_some_and(reach) => Some(Val::new("int64_t", Some(false))),
                "operator-" if other.is_some() => Some(Val { lvalue: Some(false), ..v.clone() }),
                _ => None,
            };
        }
        let number = |s: &instances::Parts| -> Option<String> {
            let name = bare_path(&s.base);
            if self.types.members.enums.get(&name) == Some(&false) { Some("int".to_owned()) } else { (s.pointers == 0).then(|| s.base.clone()) }
        };
        if matches!(op, "operator<<" | "operator>>") {
            return usual(&number(&shape)?, "int").map(|t| Val::new(t, Some(false)));
        }
        usual(&number(&shape)?, &number(&other?)?).map(|t| Val::new(t, Some(false)))
    }

    /// `std::next(i)`, `std::exchange(p, q)`, `std::max_element(b, e)`: from the types of the arguments.
    fn library_call(&self, e: &Value, depth: usize) -> Option<Val> {
        if let Some(view) = e["f"].as_str().and_then(|f| self.view_name(f)) {
            let args = e["args"].as_array().cloned().unwrap_or_default();
            return self.view(&view, &args, &e["targs"], None, depth);
        }
        // (a `ranges::views` of the repository)
        if let Some(f) = e["f"].as_str().filter(|f| f.contains("::")) {
            let args = self.arguments(&Value::Null, &e["args"], "", e["n"].as_u64()? as usize, depth);
            return self.free_call(f, &args, Some(e), depth);
        }
        let arg = |i: usize| self.eval(&e["args"][i], depth + 1);
        let range_or_iterator = |v: Val| -> Option<Val> {
            if standard_element(&v.t).is_some() { self.library_member(&v, "begin", 0) } else { Some(Val { lvalue: Some(false), ..v }) }
        };
        let made = |t: String| self.value(t, true).map(|v| Val { lvalue: Some(false), ..v });
        match e["f"].as_str()? {
            "exchange" | "move_if_noexcept" | "launder" => arg(0),
            "next" | "prev" => arg(0),
            "ref" | "cref" => {
                let v = arg(0)?;
                let v = if e["f"] == "cref" { v.with_const(true) } else { v };
                made(format!("std::reference_wrapper<{}>", v.t))
            }
            "begin" | "end" | "cbegin" | "cend" | "rbegin" | "rend" | "crbegin" | "crend" => {
                let v = arg(0)?;
                if e["args"][0]["arr"] == true || parts(&v.t)?.pointers > 0 {
                    return Some(v);
                }
                if v.t.trim_start_matches("const ").starts_with("::") {
                    return self.member_call(&v, e["f"].as_str()?, &[], None, depth + 1);
                }
                self.library_member(&v, e["f"].as_str()?, 0)
            }
            "data" => {
                let v = arg(0)?;
                if parts(&v.t)?.pointers > 0 { Some(v) } else { self.library_member(&v, "data", 0) }
            }
            "addressof" => {
                let v = arg(0)?;
                let mut shape = parts(&v.t)?;
                shape.pointers += 1;
                Some(Val { t: shape.text(), sure_const: v.sure_const, lvalue: Some(false), array: false })
            }
            "to_address" => {
                let v = self.pointee(&arg(0)?, depth)?;
                let mut shape = parts(&v.t)?;
                shape.pointers += 1;
                Some(Val { t: shape.text(), ..v })
            }
            "find" | "find_if" | "find_if_not" | "max_element" | "min_element" | "lower_bound" | "upper_bound" | "partition_point" | "adjacent_find" | "search" | "remove_if"
            | "remove" | "unique" => range_or_iterator(arg(0)?),
            "make_pair" => {
                let one = |i: usize| arg(i).map_or_else(|| "?".to_owned(), |v| unwrapped(v.without_const().t));
                made(format!("std::pair<{},{}>", one(0), one(1)))
            }
            "make_tuple" => {
                let all: Vec<String> = (0..e["n"].as_u64()? as usize).map(|i| arg(i).map_or_else(|| "?".to_owned(), |v| unwrapped(v.without_const().t))).collect();
                made(format!("std::tuple<{}>", all.join(",")))
            }
            "tie" | "forward_as_tuple" => {
                let all: Vec<String> = (0..e["n"].as_u64()? as usize).map(|i| arg(i).map_or_else(|| "?".to_owned(), |v| format!("{}&", v.t))).collect();
                made(format!("std::tuple<{}>", all.join(",")))
            }
            "make_optional" => made(format!("std::optional<{}>", arg(0)?.without_const().t)),
            "min" | "max" => {
                let (a, b) = (arg(0)?, arg(1)?);
                (a.clone().without_const().t == b.without_const().t).then_some(a)
            }
            "clamp" => arg(0),
            "invoke" => {
                let callable = &e["args"][0];
                let callable = if callable["k"] == "auto" { &callable["e"] } else { callable };
                self.called(callable, depth + 1)
            }
            "size" => Some(Val::new("uint64_t", Some(false))),
            _ => None,
        }
    }

    /// `transform` of `std::views::transform`, also through
    /// an alias of the namespace, and of range-v3 when the repository has no such namespace; `to` of `std::ranges::to`.
    fn view_name(&self, written: &str) -> Option<String> {
        let leaf = |name: &str| -> Option<String> {
            let name = name.trim_start_matches("::");
            if matches!(name, "std::ranges::to" | "ranges::to") {
                return Some("to".to_owned());
            }
            ["std::views::", "std::ranges::views::", "ranges::views::", "ranges::view::"].iter().find_map(|p| name.strip_prefix(p)).filter(|l| !l.contains("::")).map(str::to_owned)
        };
        if let Some(found) = leaf(written) {
            return (written.trim_start_matches("::").starts_with("std::") || !self.types.is_namespace("ranges::views", &Scope { path: String::new(), env: Vec::new() })).then_some(found);
        }
        let (first, rest) = written.split_once("::").filter(|(first, _)| !first.is_empty() && *first != "std")?;
        let target = self.plain.directives.outside_alias(self.plain.visible, self.plain.path, &bare_path(&self.scope.path), first, self.plain.line)?;
        leaf(&format!("{target}::{rest}"))
    }

    /// `v | step`: Some when the step is a view of the standard library (its result, if known).
    fn piped(&self, v: &Val, step: &Value, depth: usize) -> Option<Option<Val>> {
        let mut step = step;
        while step["k"] == "auto" {
            step = &step["e"];
        }
        match step["k"].as_str()? {
            "std" | "free" => {
                let view = self.view_name(step["f"].as_str()?)?;
                let args = step["args"].as_array().cloned().unwrap_or_default();
                Some(self.view(&view, &args, &step["targs"], Some(v), depth + 1))
            }
            "global" => Some(self.view(&self.view_name(step["name"].as_str()?)?, &[], &Value::Null, Some(v), depth + 1)),
            // `r | (filter(f) | transform(g))`, `auto both = filter(f) | transform(g); r | both`
            "operator" if step["op"] == "operator|" => match self.piped(v, &step["e"], depth + 1)? {
                Some(first) => self.piped(&first, &step["r"], depth + 1),
                None => Some(None),
            },
            _ => None,
        }
    }

    /// The element of a range as a parameter of a function takes it: a reference to it, or a value made there.
    fn passed(&self, range: &Val, depth: usize) -> Option<Val> {
        if let Some(found) = standard_element(&range.t).filter(|_| range.t.contains("std::__view<")) {
            let lvalue = found.ends_with('&');
            return self.value(found, true).map(|v| Val { lvalue: Some(lvalue), ..v });
        }
        self.element(range, depth)
    }

    /// The range the view `name` of the standard library makes of `from` (or of its own first argument).
    fn view(&self, name: &str, args: &[Value], targs: &Value, from: Option<&Val>, depth: usize) -> Option<Val> {
        if depth > 14 {
            return None;
        }
        let shown = |v: &Val| if v.lvalue == Some(false) { v.t.clone() } else { format!("{}&", v.t) };
        let of = |t: String| Some(Val::new(format!("std::__view<{t}>"), Some(false)));
        let value = |i: usize| self.eval(args.get(i)?, depth + 1);
        match name {
            "iota" => return of(value(0)?.without_const().t),
            "single" => return of(value(0)?.without_const().t),
            "zip" | "cartesian_product" => {
                let all: Vec<String> = (0..args.len()).map(|i| Some(shown(&self.passed(&value(i)?, depth + 1)?))).collect::<Option<_>>()?;
                return (!all.is_empty()).then(|| of(format!("std::tuple<{}>", all.join(",")))).flatten();
            }
            _ => {}
        }
        // the number of arguments besides the range
        let own = match name {
            "transform" | "filter" | "take" | "drop" | "take_while" | "drop_while" | "stride" | "chunk" | "slide" | "chunk_by" | "split" | "lazy_split" | "join_with" | "adjacent_transform" => 1,
            _ => 0,
        };
        let (range, rest) = match from {
            Some(v) => (v.clone(), args),
            None if args.len() == own + 1 => (self.eval(&args[0], depth + 1)?, &args[1..]),
            None => return None,
        };
        let element = self.passed(&range, depth + 1)?;
        match name {
            "filter" | "take" | "drop" | "take_while" | "drop_while" | "reverse" | "common" | "all" | "stride" | "ref_view" | "cache1" | "cache_latest" | "concat" | "remove_if" => of(shown(&element)),
            "as_const" | "const_" => of(shown(&element.with_const(true))),
            "as_rvalue" | "move" => of(element.t),
            "transform" => of(shown(&self.applied(rest.first()?, &[Some(element)], depth + 1)?)),
            "keys" => of(shown(&self.component(&element, 0)?)),
            "values" => of(shown(&self.component(&element, 1)?)),
            "elements" => of(shown(&self.component(&element, targs.get(0)?.as_str()?.parse().ok()?)?)),
            "join" | "join_with" => of(shown(&self.passed(&element, depth + 1)?)),
            "chunk" | "slide" | "chunk_by" | "split" | "lazy_split" => of(format!("std::__view<{}>", shown(&element))),
            "enumerate" => of(format!("std::tuple<int64_t,{}>", shown(&element))),
            "adjacent" | "pairwise" => {
                let n: usize = if name == "pairwise" { 2 } else { targs.get(0)?.as_str()?.parse().ok()? };
                (n < 9).then(|| of(format!("std::tuple<{}>", vec![shown(&element); n].join(",")))).flatten()
            }
            "to" => {
                let target = targs.get(0)?.as_str()?;
                if target.contains('<') || !target.contains("::") {
                    return self.canonical(target).map(|t| Val::new(t, Some(false)));
                }
                let held = element.without_const().t;
                let held = match library_parts(&held) {
                    // (the pairs of a map)
                    Some((pair, inner)) if target.ends_with("map") => { if pair != "std::pair" && pair != "std::tuple" { return None; } inner.join(",") }
                    _ => held,
                };
                Some(Val::new(format!("{target}<{held}>"), Some(false)))
            }
            _ => None,
        }
    }

    /// The result of calling `f` (a lambda, a function by its name, a pointer to a member, an object) with `args`.
    fn applied(&self, f: &Value, args: &[Option<Val>], depth: usize) -> Option<Val> {
        if depth > 14 {
            return None;
        }
        let mut f = f;
        while matches!(f["k"].as_str(), Some("auto" | "address")) {
            f = &f["e"];
        }
        match f["k"].as_str()? {
            "callable" => match f["t"].as_str() {
                Some(written) => self.value(self.canonical(written)?, true).map(|v| Val { lvalue: v.lvalue.or(Some(false)), ..v }),
                None => self.returned(f, args, depth + 1),
            },
            "memptr" => {
                let written = f["name"].as_str()?;
                let (of, leaf) = split_scope(written)?;
                if self.types.is_namespace(&of, &self.scope) {
                    return self.free_call(written, args, None, depth + 1);
                }
                let first = args.first()?.clone()?;
                let object = if parts(&first.t)?.pointers == 1 || first.t.trim_start_matches("const ").starts_with("std::") { self.arrow(&first, depth + 1)? } else { first };
                let base = parts(&object.t)?.base;
                if self.member_candidates(&base, &leaf).is_some_and(|c| !c.is_empty()) {
                    return self.member_call(&object, &leaf, &args[1..], None, depth + 1);
                }
                self.field(&object, &leaf).map(|v| Val { lvalue: object.lvalue, ..v })
            }
            "member" | "global" => {
                let name = f["name"].as_str()?;
                if let Some(v) = self.eval(f, depth + 1) {
                    return self.call_value(&v, args, depth + 1);
                }
                self.free_call(name, args, None, depth + 1)
            }
            _ => self.call_value(&self.eval(f, depth + 1)?, args, depth + 1),
        }
    }

    /// what one of the functions `candidates`, which takes the lambda, passes to the parameter `at` of it: as the type of its own
    /// parameter says (`const std::function<void(const Row&)>&`), or as its body calls it (`f(row)`).
    fn passed_by(&self, candidates: &[Candidate], object: Option<&Val>, e: &Value, depth: usize) -> Option<Val> {
        if depth > 10 {
            return None;
        }
        let (at, position) = (e["at"].as_u64()? as usize, e["arg"].as_u64()? as usize);
        let exprs = e["args"].as_array().cloned().unwrap_or_default();
        let n = e["count"].as_u64().map_or(exprs.len(), |n| n as usize);
        let args: Vec<Option<Val>> = (0..n.max(position + 1)).map(|i| if i == position { Some(Val::new("callable", Some(false))) } else { exprs.get(i).filter(|x| x.is_object()).and_then(|x| self.eval(x, depth + 2)) }).collect();
        let chosen = match self.choose(candidates, &args, None, object) {
            Ok(chosen) => vec![chosen],
            Err(left) if left.len() <= 4 => left,
            Err(_) => return None,
        };
        let mut found: Option<Val> = None;
        for one in &chosen {
            let c = &one.candidate;
            let param = c.params.get(position)?;
            let mut scope = c.scope.clone();
            scope.env.extend(one.env.iter().cloned());
            let mut all = Vec::new();
            if let Some(signature) = self.types.canonical(param, &scope, 0).and_then(|t| library_parts(t.trim_start_matches("const ").trim_end_matches('&'))).filter(|(name, _)| matches!(name.as_str(), "std::function" | "std::move_only_function" | "std::copyable_function" | "std::function_ref" | "absl::AnyInvocable" | "absl::FunctionRef")).and_then(|(_, args)| args.first().cloned()) {
                let list = signature.split_once('(').and_then(|(_, r)| r.strip_suffix(')'))?;
                all.push(self.value(split_top(list, ',').get(at)?.clone(), true)?);
            } else {
                let ids = if c.member { self.definition(c.id) } else { self.free_definition(c.id) };
                let [id] = ids[..] else { return None };
                let p = &self.types.graph.get_node(id).ok()?.properties;
                let calls: Vec<Value> = serde_json::from_str(p.get_string("cpp_parameter_calls")?).ok()?;
                let line = p.get_int("line_end").unwrap_or(i64::MAX);
                let types = Types { view: instances::View { lines: (p.get_int("line_start").unwrap_or(0), line), ..self.types.view }, ..self.types };
                let class = (c.member || c.scope.path.contains('<')).then(|| types.instance(&c.scope.path).map(|i| i.class)).flatten();
                let inner = Reader { types, class, scope, cv: ObjectCv::caller(p), plain: self.plain, bound: Default::default(), place: (p.get_string("path").unwrap_or("").to_owned(), p.get_int("line_start").unwrap_or(0), line), picked: Default::default() };
                for call in calls.iter().filter(|call| call["at"].as_u64() == Some(position as u64)) {
                    all.push(inner.eval(call["args"].get(at)?, depth + 3)?);
                }
            }
            for v in all {
                let plain = |v: &Val| v.clone().without_const().t;
                match &found {
                    Some(before) if plain(before) != plain(&v) => return None,
                    // (once `const`, once not)
                    Some(before) if before.t != v.t => found = Some(Val { sure_const: false, ..before.clone() }),
                    Some(_) => {}
                    None => found = Some(v),
                }
            }
        }
        found
    }

    /// what the call a lambda is given to passes to its parameter.
    fn given_to_lambda(&self, e: &Value, depth: usize) -> Option<Val> {
        let at = e["at"].as_u64()? as usize;
        if let Some(member) = e["m"].as_str() {
            // `o.transform([](auto& x) {…})` of an optional or an expected
            let v = self.eval(&e["e"], depth + 1)?;
            let object = if e["arrow"] == true { self.arrow(&v, depth + 1)? } else { v };
            let shape = parts(&object.t).filter(|s| s.pointers == 0)?;
            if shape.base.starts_with("::") {
                return self.passed_by(&self.member_candidates(&shape.base, member)?, Some(&object), e, depth);
            }
            let (base, args) = library_parts(&shape.base)?;
            if at != 0 || !matches!(base.as_str(), "std::optional" | "std::expected" | "tl::expected" | "tl::optional" | "boost::optional") {
                return None;
            }
            let held = match member {
                "transform" | "and_then" | "map" => args.first()?,
                "transform_error" | "or_else" | "map_error" => args.get(1)?,
                _ => return None,
            };
            return Some(Val::new(held.clone(), object.lvalue).with_const(shape.constant));
        }
        let Some(view) = self.view_name(e["f"].as_str()?) else {
            let candidates = self.function_candidates(e["f"].as_str()?, &vec![None; e["args"].as_array()?.len()], false)?;
            return self.passed_by(&candidates, self.own_object(&candidates, e["f"].as_str()?).as_ref(), e, depth);
        };
        let last = match view.as_str() {
            "transform" | "filter" | "take_while" | "drop_while" | "remove_if" => 1,
            "chunk_by" => 2,
            _ => return None,
        };
        if at >= last {
            return None;
        }
        let range = match e.get("from") {
            Some(from) => self.eval(from, depth + 1)?,
            None if e["arg"].as_u64()? == 1 => self.eval(&e["args"][0], depth + 1)?,
            None => return None,
        };
        self.passed(&range, depth + 1)
    }

    /// The type a call of the function (or class) `written` gives.
    fn free_call(&self, written: &str, args: &[Option<Val>], site: Option<&Value>, depth: usize) -> Option<Val> {
        if depth > 14 {
            return None;
        }
        let given = site.and_then(|s| s["args"].as_array()).cloned().unwrap_or_default();
        let targs = site.map_or(&Value::Null, |s| &s["targs"]);
        // `T(…)`, `Box<int>(…)`: a value of the class
        let whole = match targs.as_array() {
            Some(all) => format!("{written}<{}>", all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")),
            None => written.to_owned(),
        };
        let explicit = self.explicit(targs);
        if let Some(candidates) = self.function_candidates(written, args, explicit.is_some()) {
            if !candidates.is_empty() {
                let object = self.own_object(&candidates, written);
                return match self.choose(&candidates, args, explicit.as_deref(), object.as_ref()) {
                    Ok(chosen) => self.result(&chosen, &given, depth),
                    Err(left) => {
                        let all: Vec<Val> = left.iter().map(|c| self.result(c, &given, depth)).collect::<Option<_>>()?;
                        let first = all.first()?.clone();
                        all.iter().all(|v| v.t == first.t).then_some(first)
                    }
                };
            }
        } else {
            return None;
        }
        // `rv::transform(…)` with `namespace rv = std::views;` in the file
        if let Some(view) = self.view_name(written) {
            return self.view(&view, &given, targs, None, depth);
        }
        if let Some(t) = self.canonical(&whole) {
            let t = if targs.is_array() { t } else { self.class_arguments(&t, args).unwrap_or(t) };
            return Some(Val::new(t, Some(false)));
        }
        // `stl::forward<T>(x)` after `namespace stl { using std::forward; }`
        if let Some(leaf) = self.library_name(written) {
            let one = || given.first().filter(|_| given.len() == 1).and_then(|e| self.eval(e, depth + 1));
            match (leaf.as_str(), targs.as_array().map(Vec::as_slice)) {
                ("move", _) => return one().map(|v| Val { lvalue: Some(false), ..v }),
                ("forward", Some([t])) => {
                    let v = self.value(self.canonical(t.as_str()?)?, true)?;
                    return Some(Val { lvalue: Some(v.lvalue == Some(true)), ..v });
                }
                ("as_const", _) => return one().map(|v| v.with_const(true)),
                ("get", Some([at])) if at.as_str().is_some_and(|t| t.bytes().all(|b| b.is_ascii_digit())) => return self.component(&one()?, at.as_str()?.parse().ok()?),
                ("declval", Some([t])) => return self.value(self.canonical(t.as_str()?)?, true),
                (_, None) if !given.is_empty() => {
                    let tree = serde_json::json!({"k": "std", "f": leaf, "n": given.len(), "args": given});
                    if let Some(found) = self.library_call(&tree, depth + 1) {
                        return Some(found);
                    }
                }
                _ => {}
            }
            if let Some(t) = crate::watcher::cpp_library::function(&format!("std::{leaf}")) {
                return self.value(self.canonical(t)?, true).map(|v| Val { lvalue: Some(false), ..v });
            }
        }
        if let Some(t) = crate::watcher::cpp_library::function(written) {
            return self.value(self.canonical(t)?, true).map(|v| Val { lvalue: Some(false), ..v });
        }
        // (`std::vector v(…)`, `Overloaded{…}`: the arguments are deduced, not known)
        None
    }

    /// `forward` when `written` (`stl::forward`) is a name of the standard library that a namespace of the repository declares again.
    fn library_name(&self, written: &str) -> Option<String> {
        let (space, leaf) = written.trim_start_matches("::").rsplit_once("::")?;
        let of = instances::levels_of(&self.scope.path).into_iter().find_map(|level| {
            let whole = if level.is_empty() { space.to_owned() } else { format!("{level}::{space}") };
            self.types.view.directives.reexported(self.types.view.visible, &whole, leaf)
        })?;
        of.trim_start_matches("::").strip_prefix("std::").filter(|l| !l.contains("::")).map(str::to_owned)
    }

    /// The functions the name `written` of a call may mean, for the language's lookup: the members of the caller's class, then the
    /// nearest namespace that declares it (with the usings in force) and the namespaces of the arguments. None: not known.
    pub fn function_candidates(&self, written: &str, args: &[Option<Val>], template: bool) -> Option<Vec<Candidate>> {
        let _ = template;
        let members = self.types.members;
        // (a function the source defines after the call is not there yet; with an argument that is not known a template may find it later)
        // (nor with one that depends on a parameter of the template)
        let known = args.iter().all(|a| a.as_ref().is_some_and(|v| !unsure(&v.t)));
        let later = |id: NodeId, path: &str| known && path == self.types.view.path && self.types.graph.get_node(id).is_ok_and(|n| n.properties.get_int("line_start").is_some_and(|l| l > self.types.view.lines.1));
        let functions = |key: &str| -> Vec<NodeId> {
            // (a member defined outside its class is no function of a namespace)
            let of_class = |id: &NodeId| members.member_definitions.contains(id);
            let mut all: Vec<NodeId> = members.free_functions.get(key).into_iter().flatten().chain(members.template_functions.get(key).into_iter().flatten())
                .chain(members.index.specializations.get(key).into_iter().flatten())
                .filter(|(id, f)| self.types.view.visible.contains(f) && !of_class(id) && !later(*id, f)).map(|(id, _)| *id).collect();
            all.sort_unstable();
            all.dedup();
            all
        };
        let make = |ids: Vec<NodeId>, key: &str| -> Option<Vec<Candidate>> {
            let space = super::target_namespace(key);
            let scope = Scope { path: if space.is_empty() { String::new() } else { format!("::{space}") }, env: Vec::new() };
            ids.into_iter().map(|id| self.candidate(id, scope.clone(), false)).collect()
        };
        if let Some((of, leaf)) = split_scope(written) {
            // `ns::f(…)`, `C<T>::f(…)`
            let absolute = of.starts_with("::");
            let plain = bare_path(&of);
            if !of.contains('<') {
                let first = plain.split("::").next()?;
                // (`Policy::run()` with `Policy` a parameter of the class template)
                if !absolute && self.canonical(first).is_some_and(|t| t.starts_with('\'')) {
                    return Some(Vec::new());
                }
                let mut start = self.scope.path.clone();
                while self.types.instance(&start).is_some() {
                    start = parent_of(&start);
                }
                let start = bare_path(&start);
                let view = &self.types.view;
                let nominated = if absolute || first.is_empty() { Vec::new() } else { view.directives.nominated(view.visible, view.path, &start, view.lines.1, first).flatten().unwrap_or_default() };
                for level in if absolute { vec![String::new()] } else { instances::levels_of(&self.scope.path) } {
                    let own = if level.is_empty() { format!("{plain}::{leaf}") } else { format!("{level}::{plain}::{leaf}") };
                    // (`EBML::size()` after `using namespace lib;`: a name of `lib` is as near as one of the namespace that has the directive)
                    let mut keys: Vec<String> = nominated.iter().filter(|(at, _)| *at == level).map(|(_, space)| format!("{space}::{plain}::{leaf}")).chain([own]).collect();
                    keys.sort();
                    keys.dedup();
                    let mut found: Vec<(String, Vec<NodeId>)> = keys.into_iter().map(|key| { let all = functions(&key); (key, all) }).filter(|(key, all)| !all.is_empty() && !members.index_has_class(super::target_namespace(key))).collect();
                    if found.len() > 1 {
                        return None;
                    }
                    if let Some((key, all)) = found.pop() {
                        return make(all, &key);
                    }
                }
                if plain.is_empty() {
                    let found = functions(&leaf);
                    return make(found, &leaf);
                }
            }
            if let Some(t) = self.canonical(&of).filter(|t| self.types.instance(t).is_some()) {
                return self.member_candidates(&t, &leaf);
            }
            // (through a namespace alias)
            let first = plain.split("::").next()?;
            if let super::AliasLookup::Namespace(target) = self.plain.directives.alias(self.plain.visible, self.plain.path, &bare_path(&self.scope.path), first, self.plain.line) {
                let key = format!("{target}{}::{leaf}", &plain[first.len()..]);
                return make(functions(&key), &key);
            }
            return Some(Vec::new());
        }
        // the classes around the call
        let mut level = self.scope.path.clone();
        while !level.is_empty() && self.types.instance(&level).is_some() {
            match self.types.declaring(&level, written, 0) {
                // (a base that depends on a parameter of the template is not looked at for a name written alone)
                Ok(found) if level.contains('\'') && !found.is_empty() && !found.contains(&level) && !self.types.bases(&level, 0).iter().flatten().any(|b| !b.contains('\'') && found.iter().any(|f| f == b || self.types.derives(b, f, 0))) => {}
                Ok(found) if !found.is_empty() => {
                    let own = self.member_candidates(&level, written)?;
                    // (the name of the class itself is a construction, a data member a call of its value)
                    return if own.is_empty() || own.iter().any(|c| c.scope.path.ends_with(&format!("::{written}")) || super::instances::bare_path(&c.scope.path).rsplit("::").next() == Some(written)) { Some(Vec::new()) } else { Some(own) };
                }
                Ok(_) => {}
                Err(()) => return None,
            }
            level = parent_of(&level);
        }
        let start = bare_path(&level);
        let view = &self.types.view;
        let mut found: Vec<Candidate> = Vec::new();
        let brought: Vec<String> = view.directives.declarations_of(view.visible, view.path, &start, written, view.lines.1).into_iter()
            .filter_map(|(at, name)| view.directives.declared_function(&at, &name)).collect();
        let nominated = match view.directives.nominated(view.visible, view.path, &start, view.lines.1, written) {
            Some(None) => return None,
            Some(Some(all)) => all,
            None => Vec::new(),
        };
        for at in super::levels(&start) {
            let key = if at.is_empty() { written.to_owned() } else { format!("{at}::{written}") };
            found.extend(make(functions(&key), &key)?);
            for (space, target) in &nominated {
                if *space == at {
                    let key = format!("{target}::{written}");
                    found.extend(make(functions(&key), &key)?);
                }
            }
            if !found.is_empty() {
                break;
            }
            // (a class or a variable of that name hides what is farther)
            if members.index_has_class(&key) || members.variables.contains_key(&key) {
                return Some(Vec::new());
            }
        }
        for key in brought {
            found.extend(make(functions(&key), &key)?);
        }
        // the namespaces of the arguments; with an argument that is not known a namespace elsewhere may add a function
        let mut spaces: Vec<String> = args.iter().flatten().flat_map(|v| self.associated(&v.t)).collect();
        spaces.sort();
        spaces.dedup();
        for space in spaces {
            let key = if space.is_empty() { written.to_owned() } else { format!("{space}::{written}") };
            found.extend(make(functions(&key), &key)?);
        }
        found.sort_by_key(|c| c.id);
        found.dedup_by_key(|c| c.id);
        Some(found)
    }

    /// The function a call selects among `candidates`; Err: the ones that may be meant.
    pub fn choose(&self, candidates: &[Candidate], args: &[Option<Val>], explicit: Option<&[String]>, object: Option<&Val>) -> Result<Chosen, Vec<Chosen>> {
        // (`template <> void f(char)` is no overload: the template is chosen, see `specialized`)
        let own: Vec<Candidate>;
        let candidates = if candidates.iter().any(|c| c.special) && !candidates.iter().all(|c| c.special) {
            own = candidates.iter().filter(|c| !c.special).cloned().collect();
            &own[..]
        } else {
            candidates
        };
        struct Fit {
            chosen: Chosen,
            ranks: Vec<Rank>,
            /// the parameter is taken by value (or is the object of a member)
            values: Vec<bool>,
        }
        let n = args.len();
        // (`std::int64_t` is one of `long` and `long long`: the one the overloads name, when only one does)
        let names = |i: usize, t: &str| candidates.iter().any(|c| c.params.get(i).and_then(|p| parts(p)).is_some_and(|p| p.pointers == 0 && built_in(&p.base).as_deref() == Some(t)));
        let settle = |i: usize, v: &Val| -> Val {
            for (fixed, long, longer) in [("int64_t", "long", "long long"), ("uint64_t", "unsigned long", "unsigned long long")] {
                if v.t.trim_start_matches("const ") == fixed && !names(i, fixed) {
                    let t = match (names(i, long), names(i, longer)) { (true, false) => long, (false, true) => longer, _ => continue };
                    return Val { t: t.to_owned(), ..v.clone() };
                }
            }
            v.clone()
        };
        let args: Vec<Option<Val>> = args.iter().enumerate().map(|(i, a)| a.as_ref().map(|v| settle(i, v))).collect();
        let mut fits: Vec<Fit> = Vec::new();
        for c in candidates {
            let pack = c.params.last().is_some_and(|p| p.ends_with("..."));
            let fixed = c.params.len() - usize::from(pack);
            if n < c.required.min(fixed) || n > c.params.len() && !pack && !c.variadic {
                continue;
            }
            let mut env: Env = Vec::new();
            if let Some(given) = explicit {
                match self.given(c, given) {
                    Some(found) => env = found,
                    None => continue,
                }
            }
            let written = env.len();
            let mut ranks: Vec<Rank> = Vec::new();
            if let Some(object) = object.filter(|_| c.member && !c.fixed) {
                match object_rank(object, &c.tail) {
                    Some(rank) => ranks.push(rank),
                    None => continue,
                }
            } else if object.is_some() {
                ranks.push((EXACT, EXACT));
            }
            let mut viable = true;
            // a parameter of the template is deduced from every argument that names it
            let depends = |t: &str, env: &Env| t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| c.template.iter().any(|p| p.name == w && !w.is_empty() && instances::lookup(&env[..written.min(env.len())].to_vec(), w).is_none()));
            let mut packed: Vec<Option<String>> = Vec::new();
            for (i, arg) in args.iter().enumerate() {
                let (param, in_pack) = match c.params.get(i).filter(|_| i < fixed) {
                    Some(p) => (p.as_str(), false),
                    None if pack => (c.params[fixed].trim_end_matches("...").trim(), true),
                    None => {
                        ranks.push((ELLIPSIS, ELLIPSIS));
                        continue;
                    }
                };
                let Some(arg) = arg else {
                    // (`T`, `T&&`, `const T&` take whatever it is)
                    let bare = param.trim_start_matches("const ").trim_end_matches('&').trim();
                    let any = c.template.iter().any(|p| p.name == bare && p.kind == Kind::Type) && !(param.ends_with('&') && !param.ends_with("&&") && !param.starts_with("const "));
                    ranks.push((EXACT, if any { BINDING } else { NONE }));
                    if in_pack { packed.push(None); }
                    continue;
                };
                if depends(param, &env) {
                    match self.deduce(c, param, arg, &mut env, in_pack, &mut packed) {
                        Some(rank) => ranks.push(rank),
                        None => {
                            viable = false;
                            break;
                        }
                    }
                    continue;
                }
                let mut scope = c.scope.clone();
                scope.env.extend(env.iter().cloned());
                let rank = match self.types.canonical(param, &scope, 0) {
                    Some(t) if !unsure(&t) => self.convert(arg, &t),
                    // (`size_type` of a container of a parameter: an unsigned number whatever it holds)
                    _ if param.trim_start_matches("const ").trim_end_matches('&').trim().rsplit("::").next() == Some("size_type") => self.convert(arg, &if param.ends_with('&') { "const uint64_t&" } else { "uint64_t" }.to_owned()),
                    _ => (EXACT, NONE),
                };
                if rank.0 == NONE {
                    viable = false;
                    break;
                }
                ranks.push(rank);
            }
            if !viable {
                continue;
            }
            if pack {
                if let Some(p) = c.template.iter().rev().find(|p| p.pack && instances::lookup(&env, &p.name).is_none()) {
                    env.push((p.name.clone(), if packed.iter().all(Option::is_some) { Arg::Pack(packed.into_iter().flatten().collect()) } else { Arg::Unknown }));
                }
            }
            // `template <class C, class T> C take(std::vector<T>&)`: nothing says what `C` is, the function is not one the
            // call may mean
            let named = |name: &str| c.params.iter().any(|t| t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '#')).any(|w| w == name));
            if !c.cut && c.template.iter().any(|p| !p.pack && p.kind == Kind::Type && p.default.is_empty() && !p.name.is_empty() && instances::lookup(&env, &p.name).is_none() && !named(&p.name)) {
                continue;
            }
            // the parameters neither written nor deduced: their defaults
            for p in &c.template {
                if instances::lookup(&env, &p.name).is_none() && !p.name.is_empty() {
                    let arg = if p.pack {
                        Arg::Pack(Vec::new())
                    } else if p.default.is_empty() {
                        Arg::Unknown
                    } else {
                        let mut scope = c.scope.clone();
                        scope.env.extend(env.iter().cloned());
                        self.types.arguments(&p.default, &scope, 0).into_iter().next().filter(|t| t != "?").map_or(Arg::Unknown, Arg::One)
                    };
                    env.push((p.name.clone(), arg));
                }
            }
            // (`T&` for a text: `T` is an array of `const char`, kept here as the pointer it becomes: what a condition says of it is not known)
            let array = args.iter().enumerate().any(|(i, a)| a.as_ref().is_some_and(|v| v.array) && c.params.get(i).and_then(|p| p.strip_suffix('&')).is_some_and(|p| { let bare = p.trim_start_matches("const ").trim_end_matches('&').trim(); c.template.iter().any(|t| t.name == bare) }));
            let shape_asked = || self.types.graph.get_node(c.id).is_ok_and(|n| n.properties.get_string_list_compat("cpp_template_parameters").unwrap_or_default().iter().chain(n.properties.get_string("signature").map(str::to_owned).iter())
                .any(|w| ["is_const", "is_array", "is_pointer", "is_same", "is_class", "is_scalar"].iter().any(|t| w.contains(t))));
            match self.constraint(c, &env).filter(|_| !array || !shape_asked()) {
                Some(false) => continue,
                Some(true) => {}
                None => ranks.push((EXACT, NONE)),
            }
            // (every fit has as many ranks)
            let object = usize::from(object.is_some());
            let values = (0..ranks.len()).map(|i| i >= object && c.params.get(i - object).or(c.params.last().filter(|_| pack)).is_none_or(|p| !p.trim_end_matches("...").trim_end().ends_with('&'))).collect();
            fits.push(Fit { chosen: Chosen { candidate: c.clone(), env }, ranks, values });
        }
        let most = fits.iter().map(|f| f.ranks.len()).max().unwrap_or(0);
        for f in &mut fits {
            while f.ranks.len() < most {
                f.ranks.push((EXACT, EXACT));
                f.values.push(true);
            }
        }
        // a declaration and the definition of one function
        let mut one: Vec<Fit> = Vec::new();
        for f in fits {
            let same = |a: &Candidate, b: &Candidate| a.scope.path == b.scope.path && a.tail == b.tail && a.member == b.member && a.template.len() == b.template.len()
                && a.params.len() == b.params.len() && a.constrained == b.constrained && a.params.iter().zip(&b.params).all(|(x, y)| x == y || {
                    let read = |c: &Candidate, t: &str| self.types.canonical(t, &c.scope, 0);
                    a.template.is_empty() && read(a, x).is_some() && read(a, x) == read(b, y)
                });
            let has_body = |c: &Candidate| self.types.graph.get_node(c.id).is_ok_and(|n| n.properties.contains_key("body_prefix") || n.properties.contains_key("cpp_special_definition"));
            // (one friend met twice: as a base of either operand)
            if one.iter().any(|b| b.chosen.candidate.id == f.chosen.candidate.id && b.chosen.candidate.scope.path == f.chosen.candidate.scope.path) {
                continue;
            }
            if let Some(before) = one.iter_mut().find(|b| same(&b.chosen.candidate, &f.chosen.candidate) && !(has_body(&b.chosen.candidate) && has_body(&f.chosen.candidate))) {
                if has_body(&f.chosen.candidate) {
                    *before = f;
                }
                continue;
            }
            one.push(f);
        }
        if one.len() == 1 {
            return Ok(one.remove(0).chosen);
        }
        // (`format_string<T...>` in both: whatever the conversion, it is the same)
        let with_object = usize::from(object.is_some());
        let alike = |x: &Fit, o: &Fit, i: usize| {
            let of = |f: &Fit| i.checked_sub(with_object).and_then(|i| f.chosen.candidate.params.get(i)).filter(|p| !p.ends_with("...")).cloned();
            if i == with_object + n {
                return self.same_constraint(&x.chosen.candidate, &o.chosen.candidate);
            }
            x.ranks[i] == o.ranks[i] && of(x).is_some() && of(x) == of(o) && x.chosen.candidate.scope.path == o.chosen.candidate.scope.path
        };
        let beats = |x: &Fit, o: &Fit| {
            let pairs: Vec<(u8, u8)> = (0..x.ranks.len()).filter(|i| !alike(x, o, *i)).map(|i| {
                let (worst, best) = (x.ranks[i].1, o.ranks[i].0);
                if x.values[i] || o.values[i] { (by_value(worst), by_value(best)) } else { (worst, best) }
            }).collect();
            if !pairs.iter().all(|(a, b)| a <= b) {
                return false;
            }
            if pairs.iter().any(|(a, b)| a < b) {
                return true;
            }
            let (a, b) = (&x.chosen.candidate, &o.chosen.candidate);
            match (a.template.is_empty(), b.template.is_empty()) {
                (true, false) => true,
                (false, false) => self.more_special(a, b) && !self.more_special(b, a),
                _ => false,
            }
        };
        let best = (0..one.len()).find(|i| one[*i].ranks.iter().enumerate().all(|(at, r)| r.1 < NONE || one.iter().all(|o| alike(&one[*i], o, at))) && (0..one.len()).all(|o| o == *i || beats(&one[*i], &one[o])));
        match best {
            Some(i) => Ok(one.swap_remove(i).chosen),
            None => Err(one.into_iter().map(|f| f.chosen).collect()),
        }
    }

    /// What the arguments written in `<…>` give to the parameters of the template; None: they are not of its kind.
    fn given(&self, c: &Candidate, given: &[String]) -> Option<Env> {
        if c.template.is_empty() {
            return None;
        }
        let mut env = Env::new();
        let mut rest = given.iter();
        for p in &c.template {
            // `gather<Vector>()`, `gather<Set<int>>()`: a template or a type
            let template = |t: &String| !t.contains('<') && {
                let index = &self.types.members.index;
                let node = self.types.instance(t).map(|i| i.class);
                node.and_then(|class| index.classes.get(&class)).is_some_and(|c| !c.params.is_empty() && c.special.is_none() && !c.params.iter().all(|p| !p.default.is_empty() || p.pack)) || node.is_none() && self.types.is_alias_template(t)
            };
            let fits = |t: &String| t == "?" || p.kind == Kind::Template && (template(t) || t.starts_with("std::") && !t.contains('<')) || p.kind == Kind::Type && !template(t) && !t.starts_with('=') || p.kind == Kind::Value && (t.starts_with('=') || t.starts_with('\''));
            if p.pack {
                let all: Vec<String> = rest.by_ref().cloned().collect();
                if !all.iter().all(fits) {
                    return None;
                }
                // (the arguments of the call may add to it)
                if !all.is_empty() {
                    env.push((p.name.clone(), Arg::Pack(all)));
                }
                break;
            }
            let Some(t) = rest.next() else { break };
            if !fits(t) {
                return None;
            }
            // (a parameter without a name: `template <int>`)
            env.push((p.name.clone(), if t == "?" { Arg::Unknown } else { Arg::One(t.clone()) }));
        }
        rest.next().is_none().then_some(env)
    }

    /// The parameter `param` of the template function `c` takes `arg`: its rank, with the parameters it gives bound.
    /// `Vector<T>` names a class template, or an alias of one.
    fn names_template(&self, written: &str, scope: &Scope) -> bool {
        let name = written.split('<').next().unwrap_or("").trim();
        if name.starts_with("std::") {
            return true;
        }
        let index = &self.types.members.index;
        instances::levels_of(&scope.path).into_iter().any(|level| {
            let key = if level.is_empty() { name.trim_start_matches("::").to_owned() } else { format!("{level}::{name}") };
            index.by_raw.contains_key(&key) || index.aliases.get(&key).is_some_and(|all| all.iter().all(|id| self.types.graph.get_node(*id).is_ok_and(|n| n.properties.get_string("signature").and_then(|s| s.split_once('=')).is_some_and(|(_, t)| t.contains('<')))))
        })
    }

    fn deduce(&self, c: &Candidate, param: &str, arg: &Val, env: &mut Env, in_pack: bool, packed: &mut Vec<Option<String>>) -> Option<Rank> {
        // `M T::*member`: a pointer to a member, and nothing else
        if param.contains("::*") {
            return (arg.t == "memptr").then_some((EXACT, EXACT));
        }
        let of = parts(param).or_else(|| (param.contains('[') || param.contains('(')).then(|| instances::Parts { constant: false, base: String::new(), pointers: 0, reference: "" }))?;
        if of.base.is_empty() {
            // `T (&)[N]`, `R (*)(A)`: an array or a pointer to function
            let shape = parts(&arg.t);
            // (`char const (&)[N]` for a text)
            if arg.array && param.contains("(&") && param.contains('[') {
                let element = param.split('(').next().unwrap_or("").replace("const", "");
                let own = arg.t.trim_start_matches("const ").trim_end_matches('*').trim().to_owned();
                if element.trim() == own {
                    return Some((EXACT, EXACT));
                }
            }
            return match shape {
                Some(s) if param.contains('[') && s.pointers == 0 && !arg.t.ends_with(')') => None,
                _ => Some((EXACT, NONE)),
            };
        }
        let itself = c.template.iter().any(|p| p.name == of.base);
        // (a number or an enumeration is no `Vector<T>`)
        if !itself && of.base.ends_with('>') && parts(&arg.t).is_some_and(|a| a.pointers == 0 && (built_in(&a.base).is_some() || self.types.members.enum_nodes.contains_key(&bare_path(&a.base)))) && self.names_template(&of.base, &c.scope) {
            return None;
        }
        let forwarding = of.reference == "&&" && itself && of.pointers == 0 && !of.constant;
        let mut shape = parts(&arg.t).unwrap_or(instances::Parts { constant: false, base: arg.t.clone(), pointers: 0, reference: "" });
        if of.reference.is_empty() && shape.pointers == 0 {
            shape.constant = false;
        }
        if of.reference == "&" && !of.constant && of.pointers == 0 && arg.lvalue == Some(false) && !shape.constant {
            return None;
        }
        if of.reference == "&&" && !forwarding && arg.lvalue == Some(true) {
            return None;
        }
        let pattern = instances::Parts { reference: "", ..of.clone() }.text();
        let mut own: Env = if in_pack { env.iter().filter(|(n, _)| !c.template.iter().any(|p| p.pack && p.name == *n)).cloned().collect() } else { env.clone() };
        let before = own.len();
        let found = self.types.unify(&pattern, &shape.text(), &c.template, &mut own, &c.scope, false, 0);
        if in_pack {
            let pack = own.iter().skip(before).find(|(n, _)| c.template.iter().any(|p| p.pack && p.name == *n)).and_then(|(_, a)| match a { Arg::One(t) => Some(t.clone()), _ => None });
            packed.push(pack);
        } else {
            *env = own;
        }
        match found {
            Some(false) => None,
            Some(true) => {
                // (`T&&` before `const T&` for a value, `T&` before `const T&` for an object that is not `const`)
                let worse = of.constant && !shape.constant && (shape.pointers > 0 || of.reference == "&" && arg.sure_const) || !of.reference.is_empty() && of.reference == "&" && arg.lvalue == Some(false);
                // (an object passed as an object of its base `Base<T>`)
                let base = !itself && of.base.contains('<') && {
                    let leaf = |t: &str| instances::bare_path(t).rsplit("::").next().unwrap_or("").to_owned();
                    leaf(&of.base) != leaf(&shape.base)
                };
                let rank = if base { CONVERSION } else if !worse { EXACT } else if shape.pointers > 0 && of.pointers > 0 { QUALIFIED } else { BINDING };
                let unknown = arg.lvalue.is_none() && !of.reference.is_empty() && !forwarding;
                Some((rank, if !unknown { rank } else if of.reference == "&" && of.constant { rank.max(BINDING) } else { NONE }))
            }
            None => Some((EXACT, NONE)),
        }
    }

    /// Whether what a constrained template asks holds; None when it is not known.
    fn constraint(&self, c: &Candidate, env: &Env) -> Option<bool> {
        if !c.constrained {
            return Some(true);
        }
        let p = &self.types.graph.get_node(c.id).ok()?.properties;
        let signature = p.get_string("signature")?;
        if !signature.contains("enable_if") {
            return self.asked(c, env);
        }
        let at = signature.find("enable_if")?;
        if signature.contains(" requires") || p.get_string("cpp_template_signature").is_some_and(|s| s.contains("requires")) {
            return None;
        }
        let rest = &signature[at..];
        // (`int enable_if`: a macro wrote the condition)
        let open = rest.find('<').filter(|open| matches!(rest[..*open].trim_end(), "enable_if" | "enable_if_t"))?;
        let inner = instances::split_top(balanced(&rest[open..])?, ',');
        let mut scope = c.scope.clone();
        scope.env.extend(env.iter().cloned());
        self.types.condition(inner.first()?, &scope, 0)
    }

    /// The template `a` takes only what `b` also takes.
    /// the concepts and the `requires` clauses of the header of the candidate, for what its parameters stand
    /// for; None when one of them is not known.
    fn asked(&self, c: &Candidate, env: &Env) -> Option<bool> {
        let p = &self.types.graph.get_node(c.id).ok()?.properties;
        let mut scope = c.scope.clone();
        scope.env.extend(env.iter().cloned());
        let mut all: Vec<Option<bool>> = Vec::new();
        for w in p.get_string_list_compat("cpp_template_parameters").unwrap_or_default() {
            let parts: Vec<&str> = w.splitn(4, '|').collect();
            let [kind, name, default, of] = parts[..] else { return None };
            // `template <class T, std::enable_if_t<!std::is_const<T>::value, int> = 0>`, `…, class = std::enable_if_t<…>>`
            let enabled = [of, default].into_iter().find_map(|w| {
                let at = w.find("enable_if")?;
                let open = at + w[at..].find('<')?;
                balanced(&w[open..]).and_then(|inner| instances::split_top(inner, ',').into_iter().next())
            });
            if let Some(condition) = enabled {
                all.push(self.types.condition(&condition, &scope, 0));
                continue;
            }
            if instances::library_concept(of) {
                let (concept, rest) = of.split_once('<').map_or((of, String::new()), |(c, r)| (c, format!(",{}", r.trim_end_matches('>'))));
                all.push(if kind.ends_with("...") { None } else { self.types.condition(&format!("{concept}<{name}{rest}>"), &scope, 0) });
            } else if kind == "value" && !of.is_empty() && built_in(of).is_none() || name.is_empty() && default.starts_with("typename ") && default.contains("::") {
                all.push(None);
            }
        }
        // `template<typename,…>requires(C)(#0,#1)`, the parameters by their position
        let signature = p.get_string("cpp_template_signature").unwrap_or("");
        for clause in signature.split("requires").skip(1) {
            let text = clause.trim_start();
            let end = text.starts_with('(').then(|| {
                let mut depth = 0i32;
                text.char_indices().find_map(|(i, ch)| { depth += match ch { '(' => 1, ')' => -1, _ => 0 }; (depth == 0).then_some(i) })
            }).flatten();
            // (`requires A<T> && B<T>`, without parentheses: not read)
            let written = end.map(|end| (&text[1..end], &text[end + 1..])).filter(|(_, rest)| rest.starts_with('(') || rest.is_empty());
            all.push(written.and_then(|(inner, _)| {
                let mut named = inner.to_owned();
                for (i, param) in c.template.iter().enumerate().rev() {
                    named = named.replace(&format!("#{i}"), &param.name);
                }
                self.types.condition(&named, &scope, 0)
            }));
        }
        if all.is_empty() || !all.contains(&Some(false)) && all.contains(&None) { None } else { Some(!all.contains(&Some(false))) }
    }

    fn more_special(&self, a: &Candidate, b: &Candidate) -> bool {
        if a.params.len() != b.params.len() {
            // (a pack is less special than one parameter)
            return b.params.last().is_some_and(|p| p.ends_with("...")) && !a.params.last().is_some_and(|p| p.ends_with("..."));
        }
        let mut scope = a.scope.clone();
        scope.env.extend(a.template.iter().map(|p| (p.name.clone(), Arg::One(format!("'{}", p.name)))));
        let mut env = Env::new();
        a.params.iter().zip(&b.params).all(|(x, y)| {
            // (`char const (&)[N]` is a form `T&&` also takes)
            let array = |t: &str| t.contains("(&") && t.contains('[');
            if array(x) || array(y) {
                let bare = y.trim_start_matches("const ").trim_end_matches('&').trim();
                return array(x) && (array(y) && x == y || b.template.iter().any(|p| p.name == bare));
            }
            // (`M T::*` is a form `T` also takes)
            if x.contains("::*") || y.contains("::*") {
                return !y.contains("::*") || x.contains("::*");
            }
            let x_pack = x.ends_with("...");
            let y_pack = y.ends_with("...");
            if x_pack && !y_pack {
                return false;
            }
            let Some(own) = self.types.canonical(x.trim_end_matches("..."), &scope, 0) else { return false };
            let strip = |t: &str| parts(t).map(|p| instances::Parts { reference: "", constant: p.constant && p.pointers > 0, ..p }.text());
            let (Some(own), Some(pattern)) = (strip(&own), strip(y.trim_end_matches("..."))) else { return false };
            let named = |t: &str| t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| b.template.iter().any(|p| p.name == w && !w.is_empty()));
            if named(&pattern) {
                self.types.unify(&pattern, &own, &b.template, &mut env, &b.scope, false, 0) == Some(true)
            } else {
                self.types.canonical(&pattern, &b.scope, 0).is_some_and(|t| t == own)
            }
        })
    }

    /// The conversion of `arg` to a parameter of the type `param` (absolute, with its reference).
    fn convert(&self, arg: &Val, param: &str) -> Rank {
        let Some(p) = parts(param) else { return (EXACT, NONE) };
        let sure = |r: u8| (r, r);
        if param.contains("(*") || param.contains("(&") || param.trim_end_matches(['&', ' ']).ends_with(')') {
            return if arg.t.ends_with(')') || arg.t == "callable" { (EXACT, NONE) } else if arg.t == "nullptr_t" { sure(CONVERSION) } else { (EXACT, NONE) };
        }
        let Some(a) = parts(&arg.t) else { return (EXACT, NONE) };
        // (an iterator or a view is no number, whatever it reaches)
        if a.pointers == 0 && (a.base.starts_with("std::__iterator<") || a.base.starts_with("std::__view<")) && p.pointers == 0 && built_in(&p.base).is_some() {
            return sure(NONE);
        }
        if unsure(&arg.t) {
            return (EXACT, NONE);
        }
        // how a reference binds
        let (mut low, mut high) = (0u8, 0u8);
        let constant = arg.constant();
        match p.reference {
            "&" if !(p.constant && p.pointers == 0) => {
                if arg.lvalue == Some(false) || p.pointers == 0 && constant == Some(true) {
                    return sure(NONE);
                }
                if arg.lvalue.is_none() || p.pointers == 0 && constant.is_none() {
                    high = NONE;
                }
            }
            "&&" => {
                if arg.lvalue == Some(true) {
                    return sure(NONE);
                }
                if arg.lvalue.is_none() {
                    high = NONE;
                }
            }
            "&" => {
                // `const T&`: after `T&` for an object that is not `const`, after `T&&` for a value
                let worse = arg.lvalue == Some(false) || constant == Some(false);
                let same = arg.lvalue == Some(true) && constant == Some(true);
                low = u8::from(worse) * BINDING;
                high = u8::from(!same) * BINDING;
            }
            _ => {}
        }
        let (from, to) = self.conversion(arg, &a, &p);
        if from == NONE {
            return sure(NONE);
        }
        // (a value converted on the way binds as a value)
        if from >= PROMOTION && p.reference == "&" && !(p.constant && p.pointers == 0) && !(CONVERSION..TO_VOID).contains(&from) {
            return sure(NONE);
        }
        if from >= PROMOTION && p.reference == "&&" && high == NONE {
            high = 0;
        }
        (from.saturating_add(low), if high == NONE { NONE } else { to.saturating_add(high).min(NONE) })
    }

    fn conversion(&self, arg: &Val, a: &instances::Parts, p: &instances::Parts) -> Rank {
        let sure = |r: u8| (r, r);
        let user = |t: &str| t.starts_with("::");
        let members = self.types.members;
        let enumeration = |t: &str| members.enums.get(&bare_path(t)).copied().filter(|_| user(t));
        if a.base == p.base && a.pointers == p.pointers {
            if a.pointers == 0 {
                return sure(EXACT);
            }
            return match (a.constant, p.constant) {
                (true, false) => sure(NONE),
                (false, true) => if arg.sure_const { sure(QUALIFIED) } else { (EXACT, QUALIFIED) },
                (false, false) if !arg.sure_const => (EXACT, NONE),
                _ => sure(EXACT),
            };
        }
        let shown = |s: &instances::Parts| super::comparable(&instances::Parts { constant: false, reference: "", ..s.clone() }.text());
        let class = |s: &instances::Parts| self.types.instance(&s.base).map(|i| i.class);
        // through the classes of the repository on either side
        let both = || -> Rank {
            if a.pointers == 0 && user(&a.base) && class(a).is_some() || p.pointers == 0 && user(&p.base) && class(p).is_some() {
                if let Some(found) = self.through_classes(arg, a, p) {
                    return found;
                }
            }
            self.by_class(&shown(a), class(a), &shown(p), class(p))
        };
        let text = matches!(p.base.as_str(), "std::string" | "std::string_view") && p.pointers == 0;
        if a.base == "nullptr_t" && a.pointers == 0 {
            return if p.pointers > 0 { sure(CONVERSION) } else if built_in(&p.base).is_some() || enumeration(&p.base).is_some() { sure(NONE) }
                else if text { (USER, NONE) } else { (USER, NONE) };
        }
        if a.pointers > 0 {
            if p.pointers == 0 && matches!(p.base.as_str(), "std::ostream" | "std::istream" | "std::locale") {
                return sure(NONE);
            }
            if p.pointers == 0 {
                return if p.base == "bool" { sure(TO_BOOL) } else if text && a.base == "char" && a.pointers == 1 { sure(USER) }
                    else if built_in(&p.base).is_some() || enumeration(&p.base).is_some() { sure(NONE) } else { both() };
            }
            if a.constant && !p.constant {
                return sure(NONE);
            }
            if p.base == "void" && p.pointers == 1 {
                return sure(TO_VOID);
            }
            if a.pointers == 1 && p.pointers == 1 && user(&a.base) && user(&p.base) {
                return match self.distance(&a.base, &p.base) {
                    Some(steps) => sure(CONVERSION + 2 * steps.min(12)),
                    None if self.known_bases(&a.base) => sure(NONE),
                    None => (CONVERSION, NONE),
                };
            }
            let settled = |t: &str| built_in(t).is_some() || user(t) || t.starts_with("std::") || matches!(t, "FILE" | "tm");
            return if settled(&a.base) && settled(&p.base) && !a.base.contains('<') && !p.base.contains('<') { sure(NONE) } else { (CONVERSION, NONE) };
        }
        if p.pointers > 0 {
            // (`0` is a null pointer; a class may convert)
            return if a.base == "int" { (CONVERSION, NONE) } else if built_in(&a.base).is_some() || enumeration(&a.base).is_some() || a.base == "std::string" || a.base == "std::string_view" { sure(NONE) }
                else { both() };
        }
        if let Some(scoped) = enumeration(&a.base) {
            return if let Some(number) = built_in(&p.base) {
                if scoped { sure(NONE) } else if number == "int" { (PROMOTION, CONVERSION) } else { (PROMOTION, CONVERSION) }
            } else if enumeration(&p.base).is_some() { sure(NONE) } else { both() };
        }
        if let (Some(from), Some(to)) = (built_in(&a.base), built_in(&p.base)) {
            if from == "void" || to == "void" || to == "nullptr_t" || to == "std::byte" || from == "std::byte" {
                return sure(NONE);
            }
            let fixed = |t: &str| matches!(t, "int64_t" | "uint64_t");
            let same = |a: &str, b: &str| matches!((a, b), ("int64_t", "long" | "long long") | ("uint64_t", "unsigned long" | "unsigned long long"));
            if fixed(&from) && same(&from, &to) || fixed(&to) && same(&to, &from) {
                return (EXACT, CONVERSION);
            }
            let promotes = to == "int" && matches!(from.as_str(), "bool" | "char" | "signed char" | "unsigned char" | "short" | "unsigned short") || to == "double" && from == "float";
            return if promotes { sure(PROMOTION) } else if from.starts_with("char") && from != "char" || from == "wchar_t" { (PROMOTION, CONVERSION) } else { sure(CONVERSION) };
        }
        if built_in(&a.base).is_some() && enumeration(&p.base).is_some() {
            return sure(NONE);
        }
        if user(&a.base) && user(&p.base) {
            if let Some(steps) = self.distance(&a.base, &p.base) {
                return sure(CONVERSION + 2 * steps.min(12));
            }
        }
        // two classes of a library: one may be a base of the other
        let library = |t: &str| !user(t) && built_in(t).is_none();
        if library(&a.base) && library(&p.base) && !text && a.base != "callable" {
            const OUTPUT: [&str; 7] = ["std::ofstream", "std::ostringstream", "std::stringstream", "std::fstream", "std::iostream", "std::osyncstream", "std::ostream"];
            const INPUT: [&str; 6] = ["std::ifstream", "std::istringstream", "std::stringstream", "std::fstream", "std::iostream", "std::istream"];
            if p.base == "std::ostream" && OUTPUT.contains(&a.base.as_str()) || p.base == "std::istream" && INPUT.contains(&a.base.as_str()) {
                return sure(CONVERSION);
            }
            // `std::shared_ptr<Leaf>` for a `std::shared_ptr<Base>`, by the constructor that takes a pointer that converts
            let held = |t: &str| ["std::shared_ptr<", "std::unique_ptr<", "std::weak_ptr<"].into_iter().find_map(|kind| t.strip_prefix(kind).and_then(|r| r.strip_suffix('>')).map(|inner| (kind, instances::split_top(inner, ',').first().map(|s| s.trim().to_owned()).unwrap_or_default())));
            if let (Some((from, of)), Some((to, wanted))) = (held(&a.base), held(&p.base)) {
                let allowed = from == to || to == "std::shared_ptr<" || from == "std::shared_ptr<" && to == "std::weak_ptr<";
                if !allowed {
                    return sure(NONE);
                }
                let pointer = |t: &str| format!("{t}*");
                if let (Some(x), Some(y)) = (parts(&pointer(&of)), parts(&pointer(&wanted))) {
                    let (low, high) = if unsure(&of) || unsure(&wanted) { (EXACT, NONE) } else { self.conversion(&Val::new(&pointer(&of), Some(false)), &x, &y) };
                    return if low == NONE { sure(NONE) } else { (USER, if high == NONE { NONE } else { USER }) };
                }
            }
            let known = self.by_class(&shown(a), None, &shown(p), None);
            return if known == (USER, NONE) { (CONVERSION, NONE) } else { known };
        }
        if a.base == "memptr" {
            return if p.base.starts_with("std::function<") { sure(USER) } else if built_in(&p.base).is_some() { sure(NONE) } else { (USER, NONE) };
        }
        if a.base == "callable" {
            return if p.base.starts_with("std::function<") { sure(USER) } else if built_in(&p.base).is_some() || text { sure(NONE) } else { (USER, NONE) };
        }
        both()
    }

    /// The conversion of `arg` to the class or enumeration `p` of the repository, or of an object of a class of the repository to `p`: through a
    /// constructor that is not `explicit`, or an operator.
    fn through_classes(&self, arg: &Val, a: &instances::Parts, p: &instances::Parts) -> Option<Rank> {
        let index = &self.types.members.index;
        let mut open = false;
        let mut sure = false;
        if p.pointers == 0 && p.base.starts_with("::") {
            if let Some(to) = self.types.instance(&p.base) {
                let info = index.classes.get(&to.class)?;
                let leaf = bare_path(&p.base).rsplit("::").next()?.split('@').next()?.to_owned();
                open |= !info.known || unsure(&p.base);
                let named = |class: &NodeId, leaf: &str| -> Vec<NodeId> { index.functions.get(class).into_iter().flatten().filter(|id| self.types.function_name(**id).as_deref() == Some(leaf)).copied().collect() };
                let mut constructors: Vec<(NodeId, String, String)> = named(&to.class, &leaf).into_iter().map(|id| (id, p.base.clone(), leaf.clone())).collect();
                // `using Base::Base;`
                for using in info.usings.iter().filter(|u| { let mut p = u.rsplit("::"); p.next() == p.next() }) {
                    let wanted = using.rsplit("::").next().unwrap_or("").to_owned();
                    let from = self.types.bases(&p.base, 0).into_iter().flatten().find(|b| bare_path(b).rsplit("::").next() == Some(wanted.as_str()));
                    match from.and_then(|b| self.types.instance(&b).map(|i| (b, i))) {
                        Some((base, here)) if index.classes.get(&here.class).is_some_and(|c| c.known && c.usings.is_empty()) => constructors.extend(named(&here.class, &wanted).into_iter().map(|id| (id, base.clone(), wanted.clone()))),
                        _ => open = true,
                    }
                }
                for (id, at, leaf) in &constructors {
                    let c = self.candidate(*id, Scope { path: at.clone(), env: Vec::new() }, false)?;
                    let signature = self.types.graph.get_node(*id).ok()?.properties.get_string("signature")?.to_owned();
                    let head = signature.split(&format!("{leaf}(")).next().unwrap_or("").to_owned();
                    if head.split_whitespace().any(|w| w == "explicit") || c.required > 1 || c.params.is_empty() && !c.variadic {
                        continue;
                    }
                    if !c.template.is_empty() || head.contains("explicit(") {
                        open = true;
                        continue;
                    }
                    let Some(param) = c.params.first() else { open = true; continue };
                    let Some(t) = self.types.canonical(param, &c.scope, 0).filter(|t| !unsure(t)) else { open = true; continue };
                    let Some(q) = parts(&t) else { open = true; continue };
                    // (its copy constructor converts nothing)
                    if (q.base == p.base || q.base == *at) && q.pointers == 0 {
                        continue;
                    }
                    // one user's conversion at most: only `std::string` from a text is more than a standard one
                    let (low, high) = if (a.base.starts_with("::") && a.pointers == 0) && (q.base.starts_with("::") && q.pointers == 0) {
                        match self.distance(&a.base, &q.base) { Some(_) => (CONVERSION, CONVERSION), None if a.base == q.base => (EXACT, EXACT), None => (NONE, NONE) }
                    } else {
                        self.conversion(arg, a, &q)
                    };
                    if low < USER {
                        if high < USER { sure = true } else { open = true }
                    }
                }
            }
        }
        if a.pointers == 0 && a.base.starts_with("::") {
            let mut pending = vec![a.base.clone()];
            for _ in 0..32 {
                let Some(t) = pending.pop() else { break };
                let Some(here) = self.types.instance(&t) else { open |= !self.types.members.enum_nodes.contains_key(&bare_path(&t)); continue };
                open |= index.classes.get(&here.class).is_none_or(|c| !c.known);
                for id in index.functions.get(&here.class).into_iter().flatten() {
                    let Some(to) = self.types.function_name(*id).and_then(|n| n.strip_prefix("operator ").map(str::to_owned)) else { continue };
                    if matches!(to.as_str(), "new" | "delete") || to.starts_with("co_") {
                        continue;
                    }
                    let signature = self.types.graph.get_node(*id).ok()?.properties.get_string("signature").unwrap_or("").to_owned();
                    if signature.split("operator").next().unwrap_or("").contains("explicit") {
                        continue;
                    }
                    let Some(q) = self.types.canonical(&to, &Scope { path: t.clone(), env: Vec::new() }, 0).filter(|t| !unsure(t)).and_then(|t| parts(&t)) else { open = true; continue };
                    if q.base == p.base && q.pointers == p.pointers {
                        sure = true;
                    } else if q.pointers == 0 && p.pointers == 0 && built_in(&q.base).is_some() && built_in(&p.base).is_some() {
                        // (`operator int` for a `bool`)
                        open = true;
                        sure = true;
                    }
                }
                for base in self.types.bases(&t, 0) {
                    match base { Some(b) if b.starts_with("::") => pending.push(b), Some(b) if b.starts_with("std::") && p.base.starts_with("::") => {}, _ => open = true }
                }
            }
        }
        Some(if sure { (USER, USER) } else if open { (USER, NONE) } else { (NONE, NONE) })
    }

    /// A conversion through a constructor or an operator, as the plain reading knows them.
    fn by_class(&self, a: &str, from: Option<NodeId>, p: &str, to: Option<NodeId>) -> Rank {
        let members = self.types.members;
        // (the plain reading compares classes without their arguments)
        if from.is_some() && from == to {
            return (USER, NONE);
        }
        match members.rank(a, from, p, to) {
            Some(3) => (USER, USER),
            Some(2) => (CONVERSION, TO_VOID - 2),
            Some(_) => (EXACT, USER),
            None if members.incompatible(self.types.graph, a, from, p, to) => (NONE, NONE),
            None => (USER, NONE),
        }
    }

    /// How many steps from the class `from` up to its base `to`.
    fn distance(&self, from: &str, to: &str) -> Option<u8> {
        let mut level = vec![from.to_owned()];
        for steps in 0..16u8 {
            level = level.iter().flat_map(|t| self.types.bases(t, 0)).flatten().collect();
            if level.is_empty() {
                return None;
            }
            if level.iter().any(|t| t == to) {
                return Some(steps);
            }
        }
        None
    }

    fn known_bases(&self, t: &str) -> bool {
        self.types.bases(t, 0).into_iter().all(|b| b.is_some_and(|b| b.starts_with("std::") || b.starts_with("::") && self.known_bases(&b)))
    }

    /// The definitions that stand for the function `id`: its one definition outside the class, the one of the caller's file among
    /// several, or one for each build (`subprocess-posix.cc`, `subprocess-win32.cc`). Empty: not known.
    fn definition(&self, id: NodeId) -> Vec<NodeId> {
        let members = self.types.members;
        match members.definitions.get(&id).map(Vec::as_slice) {
            Some([one]) => vec![*one],
            None | Some([]) if members.unlinked.contains(&id) => Vec::new(),
            None | Some([]) => vec![id],
            Some(several) => {
                let own = super::own_definitions(self.types.graph, several.to_vec(), self.types.view.path, self.types.view.visible);
                if own.len() == 1 || super::per_build(self.types.graph, &own, self.types.view.path) { own } else { Vec::new() }
            }
        }
    }

    /// The definitions of the free function whose declaration the site sees: itself, or the one written in a source the site does not see.
    fn free_definition(&self, id: NodeId) -> Vec<NodeId> {
        let graph = self.types.graph;
        let body = |id: NodeId| graph.get_node(id).is_ok_and(|n| n.properties.contains_key("body_prefix") || n.properties.contains_key("cpp_special_definition"));
        if body(id) {
            return vec![id];
        }
        let Ok(node) = graph.get_node(id) else { return Vec::new() };
        let p = &node.properties;
        let Some(key) = p.get_string("qualified_name").or_else(|| p.get_string("name")).map(plain_name) else { return Vec::new() };
        // (a prototype has its parameters in its text only)
        let space = super::target_namespace(&key);
        let scope = Scope { path: if space.is_empty() { String::new() } else { format!("::{space}") }, env: Vec::new() };
        let params = |id: NodeId| -> Option<Vec<String>> {
            let c = self.candidate(id, scope.clone(), false)?;
            Some(c.params.iter().map(|t| self.types.canonical(t, &scope, 0).map_or_else(|| super::comparable(t), |t| t.trim_end_matches('&').trim_start_matches("const ").to_owned())).collect())
        };
        let wanted = params(id);
        let same = |id: NodeId, other: &codegraph::Node| wanted.is_some() && params(id) == wanted
            && other.properties.contains_key("cpp_template_signature") == p.contains_key("cpp_template_signature");
        let found: Vec<NodeId> = self.types.members.free_functions.get(&key).into_iter().flatten().chain(self.types.members.index.elsewhere.get(&key).into_iter().flatten()).filter(|(other, f)| *other != id && body(*other)
            && graph.get_node(*other).is_ok_and(|n| same(*other, n) && (self.types.view.visible.contains(f) || n.properties.get_bool("cpp_internal_linkage") != Some(true) && !super::is_header(f))))
            .map(|(id, _)| *id).collect();
        let own = super::own_definitions(graph, found, self.types.view.path, self.types.view.visible);
        if own.len() == 1 || super::per_build(graph, &own, self.types.view.path) { own } else { Vec::new() }
    }

    /// The definitions of the function chosen, which is kept for the pass over the instances.
    fn pick(&self, chosen: Chosen, definitions: impl Fn(NodeId) -> Vec<NodeId>) -> Vec<NodeId> {
        let found = definitions(chosen.candidate.id);
        *self.picked.borrow_mut() = Some(chosen);
        found
    }

    /// The member function a site with a receiver expression calls.
    pub fn member_target(&self, site: &Value) -> Option<Vec<NodeId>> {
        let arrow = site["receiverExprArrow"].as_bool()?;
        let callee: String = site["callee"].as_str()?.split_whitespace().collect();
        let name = site["receiverMember"].as_str().or_else(|| callee.rsplit(['.', '>']).next())?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        let v = self.eval(&site["receiverExpr"], 0)?;
        let mut object = if arrow { self.arrow(&v, 0)? } else { v };
        // (`std::move(x).f()`)
        let receiver = callee.strip_suffix(name).unwrap_or("").trim_end_matches(['.', '>', '-']);
        if receiver.starts_with("std::move(") && receiver.ends_with(')') && !arrow {
            object.lvalue = Some(false);
        }
        let shape = parts(&object.t).filter(|s| s.pointers == 0 && s.base.starts_with("::"))?;
        let n = site["arguments"].as_u64()? as usize;
        let candidates = self.member_candidates(&shape.base, name)?;
        let args = self.arguments(&site["argumentTypes"], &site["argumentExprs"], site["argumentValues"].as_str().unwrap_or(""), n, 0);
        // `x.f<A, B>(…)`
        let explicit = template_arguments_of(&callee).map(|written| self.types.arguments(&written, &self.scope, 0));
        let chosen = self.choose(&candidates, &args, explicit.as_deref(), Some(&object)).ok()?;
        Some(self.pick(chosen, |id| self.definition(id)))
    }

    /// The function a site that names one calls: `f(…)`, `n::f<A>(…)`, `C<T>::f(…)`.
    pub fn free_target(&self, site: &Value) -> Option<Vec<NodeId>> {
        let callee = site["blockCallee"].as_str().or_else(|| site["callee"].as_str())?.trim();
        if callee.contains("->") || callee.contains('.') || callee.contains('(') || callee.contains("operator") {
            return None;
        }
        let callee = callee.split_whitespace().collect::<Vec<_>>().join(" ").replace(":: ", "::").replace(" ::", "::");
        // (`using out::depth;` in a block around the call)
        let callee = site["blockUsing"].as_str().map_or(callee, |t| if t.starts_with("::") { t.to_owned() } else { format!("::{t}") });
        let (name, explicit) = match callee.strip_suffix('>') {
            Some(_) => {
                let (of, leaf) = split_scope(&callee).unwrap_or((String::new(), callee.clone()));
                let at = leaf.find('<')?;
                let args = self.types.arguments(&leaf[at + 1..leaf.len() - 1], &self.scope, 0);
                (if of.is_empty() && !callee.starts_with("::") { leaf[..at].trim().to_owned() } else { format!("{of}::{}", leaf[..at].trim()) }, Some(args))
            }
            None => (callee.clone(), None),
        };
        let n = site["arguments"].as_u64()? as usize;
        let args = self.arguments(&site["argumentTypes"], &site["argumentExprs"], site["argumentValues"].as_str().unwrap_or(""), n, 0);
        let candidates = self.function_candidates(&name, &args, explicit.is_some())?;
        if candidates.is_empty() {
            return self.construction(&callee, &args);
        }
        if candidates.is_empty() {
            return None;
        }
        // with an argument of unknown type, a function of that name in a namespace the lookup did not reach may be meant
        let leaf = name.rsplit("::").next()?;
        if args.iter().any(Option::is_none) && !name.contains("::") && self.elsewhere(leaf, &candidates) {
            return None;
        }
        let object = self.own_object(&candidates, &name);
        let chosen = match self.choose(&candidates, &args, explicit.as_deref(), object.as_ref()) {
            Ok(chosen) => chosen,
            // (one definition for each build, in branches that exclude each other)
            Err(left) => {
                let all: Vec<NodeId> = left.iter().map(|c| c.candidate.id).collect();
                return (left.iter().all(|c| c.candidate.params == left[0].candidate.params) && super::per_build(self.types.graph, &all, self.types.view.path)).then_some(all);
            }
        };
        if let Some(special) = self.specialized(&chosen, &candidates)? {
            return Some(vec![special]);
        }
        // `Box::area()` of a member that is not `static`: only from inside `Box` or what derives from it
        if object.is_none() && chosen.candidate.member && !chosen.candidate.fixed {
            let of = &chosen.candidate.scope.path;
            let inside = |mut level: String| {
                while !level.is_empty() {
                    if level == *of || self.types.derives(&level, of, 0) || bare_path(&level) == bare_path(of) {
                        return true;
                    }
                    level = parent_of(&level);
                }
                false
            };
            if !inside(self.scope.path.clone()) {
                return None;
            }
        }
        let of_class = chosen.candidate.member;
        let all = self.pick(chosen, |id| if of_class { self.definition(id) } else { self.free_definition(id) });
        let [id] = all[..] else { return Some(all) };
        // a declaration whose definition is in a source the site does not see
        let node = self.types.graph.get_node(id).ok()?;
        (of_class || node.properties.contains_key("body_prefix") || node.properties.contains_key("cpp_special_definition")).then(|| vec![id])
    }

    /// `hash_value(key)` with `key` of a type the template does not know: the functions of that name the
    /// template sees and that may take it (the choice is made at each use).
    /// `sees`: the files the source of the template includes.
    pub fn dependent_targets(&self, site: &Value, sees: &std::collections::HashSet<String>) -> Option<Vec<NodeId>> {
        let callee = site["callee"].as_str()?.trim();
        if site["dependent"] != true || callee.is_empty() || !callee.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        let n = site["arguments"].as_u64()? as usize;
        let args = self.arguments(&site["argumentTypes"], &site["argumentExprs"], site["argumentValues"].as_str().unwrap_or(""), n, 0);
        let candidates = self.function_candidates(callee, &args, false)?;
        if candidates.iter().any(|c| c.member) || self.elsewhere(callee, &candidates) {
            return None;
        }
        let left = self.choose(&candidates, &args, None, None).err()?;
        let mut out: Vec<NodeId> = Vec::new();
        let seen = |id: NodeId| self.types.graph.get_node(id).is_ok_and(|n| n.properties.get_string("path").is_some_and(|p| sees.contains(p)));
        // (defined in a source of its own, declared where the template sees it)
        let compact = |c: &Candidate| c.params.iter().map(|p| p.split_whitespace().collect::<String>()).collect::<Vec<_>>();
        let node = |c: &Candidate, of: &dyn Fn(&codegraph::PropertyMap) -> bool| self.types.graph.get_node(c.id).is_ok_and(|n| of(&n.properties));
        let declared = |c: &Candidate| node(c, &|p| p.get_string("path").is_some_and(|f| !super::is_header(f)))
            && candidates.iter().any(|d| d.id != c.id && d.scope.path == c.scope.path && seen(d.id) && node(d, &|p| p.get_bool("is_signature") == Some(true)) && compact(d) == compact(c));
        for c in left.iter().filter(|c| seen(c.candidate.id) || declared(&c.candidate)) {
            let found = self.free_definition(c.candidate.id);
            out.extend(if found.is_empty() { vec![c.candidate.id] } else { found });
        }
        out.sort_unstable();
        out.dedup();
        let written = |c: &Candidate| self.types.graph.get_node(c.id).is_ok_and(|n| n.properties.get_bool(super::macro_functions::OF_MACRO) == Some(true));
        let alone = out.len() == 1 && left.iter().all(|c| out.contains(&c.candidate.id) || written(&c.candidate));
        (out.len() > 1 || alone).then_some(out)
    }

    /// `log(level, format, args...)`: the overloads the arguments before the pack leave.
    pub fn packed_targets(&self, site: &Value, member: bool) -> Option<Vec<NodeId>> {
        let n = site["argumentsBeforePack"].as_u64()? as usize;
        let callee: String = site["callee"].as_str()?.split_whitespace().collect();
        let args = self.arguments(&site["argumentTypes"], &site["argumentExprs"], site["argumentValues"].as_str().unwrap_or(""), n, 0);
        if callee.contains("operator") {
            return None;
        }
        let (candidates, object) = if member {
            let v = self.eval(&site["receiverExpr"], 0)?;
            let object = if site["receiverExprArrow"].as_bool()? { self.arrow(&v, 0)? } else { v };
            let shape = parts(&object.t).filter(|s| s.pointers == 0 && s.base.starts_with("::"))?;
            let name = site["receiverMember"].as_str().or_else(|| callee.rsplit(['.', '>']).next()).filter(|n| !n.is_empty())?;
            (self.member_candidates(&shape.base, name)?, Some(object))
        } else {
            if callee.contains(['.', '(', '<', '>']) {
                return None;
            }
            let candidates = self.function_candidates(&callee, &args, false)?;
            let leaf = callee.rsplit("::").next()?;
            if !callee.contains("::") && !candidates.iter().any(|c| c.member) && self.elsewhere(leaf, &candidates) {
                return None;
            }
            let object = self.own_object(&candidates, &callee);
            (candidates, object)
        };
        let mut out: Vec<NodeId> = Vec::new();
        for c in candidates.iter().filter(|c| !c.special) {
            let mut short = Candidate { cut: true, ..c.clone() };
            let whole = c.params.len();
            // (the pack may be empty, or give any number of arguments)
            if whole < n && !c.variadic && !c.params.last().is_some_and(|p| p.ends_with("...")) {
                continue;
            }
            if whole > n {
                short.params.truncate(n);
                short.required = short.required.min(n);
            }
            if self.choose(std::slice::from_ref(&short), &args, None, object.as_ref()).is_ok() {
                let found = if c.member { self.definition(c.id) } else { self.free_definition(c.id) };
                out.extend(if found.is_empty() { vec![c.id] } else { found });
            }
        }
        out.sort_unstable();
        out.dedup();
        (1..=32).contains(&out.len()).then_some(out)
    }

    /// The object of a member called by its name alone: `*this`.
    fn own_object(&self, candidates: &[Candidate], name: &str) -> Option<Val> {
        let static_call = candidates.iter().all(|c| c.member) && name.contains("::");
        (candidates.iter().any(|c| c.member) && !static_call).then(|| Val { t: self.scope.path.clone(), sure_const: matches!(self.cv, ObjectCv::Const | ObjectCv::Plain), lvalue: Some(true), array: false }.with_const(self.cv == ObjectCv::Const))
    }

    /// Two templates ask the same of their parameters: `find(const K&)` and `find(const K&) const`, `requires Hashable<K>` both.
    fn same_constraint(&self, a: &Candidate, b: &Candidate) -> bool {
        let asked = |c: &Candidate| -> Option<(Vec<String>, String)> {
            let p = &self.types.graph.get_node(c.id).ok()?.properties;
            let whole = p.get_string("signature").unwrap_or("");
            (!whole.contains("enable_if") && !whole.contains("decltype(") && !whole.contains(" requires")).then(|| {
                (p.get_string_list_compat("cpp_template_parameters").unwrap_or_default(), p.get_string("cpp_template_signature").unwrap_or("").split_whitespace().collect())
            })
        };
        a.constrained && b.constrained && a.scope.path == b.scope.path && asked(a).is_some() && asked(a) == asked(b)
    }

    /// the class template `t` written without its arguments, with the ones a guide or a constructor deduces.
    fn class_arguments(&self, t: &str, args: &[Option<Val>]) -> Option<String> {
        let shape = parts(t).filter(|s| s.pointers == 0 && s.base.starts_with("::") && !s.base.ends_with('>'))?;
        let index = &self.types.members.index;
        let here = self.types.instance(&shape.base)?;
        let class = index.classes.get(&here.class).filter(|c| c.special.is_none() && !c.params.is_empty())?;
        let around = Scope { path: parent_of(&shape.base), env: Vec::new() };
        let blank = |params: Vec<String>, required: usize, template: Vec<Param>, scope: Scope| Candidate {
            id: here.class, params, required, variadic: false, template, constrained: false, special: false, fixed: false, tail: String::new(), scope, member: false, cut: false,
        };
        // the guides first ([over.match.class.deduct]): one alone may be the choice, apart from what the constructors say
        let guides: Vec<&instances::Guide> = index.guides.get(&bare_path(&shape.base)).into_iter().flatten().filter(|g| self.types.view.visible.contains(&g.path)).collect();
        let mut fitting: Vec<String> = Vec::new();
        for guide in &guides {
            let params: Vec<String> = guide.params.iter().map(|p| p.trim_end_matches('=').to_owned()).collect();
            let c = blank(params, guide.params.iter().filter(|p| !p.ends_with('=') && !p.ends_with("...")).count(), guide.template.clone(), around.clone());
            if let Ok(chosen) = self.choose(&[c], args, None, None) {
                let mut scope = around.clone();
                scope.env = chosen.env.clone();
                if let Some(found) = self.types.canonical(&guide.result, &scope, 0) {
                    fitting.push(found);
                }
            }
        }
        fitting.dedup();
        let known = |t: &String| !unsure(t);
        if let [one] = &fitting[..] {
            return Some(one.clone()).filter(known).map(|base| instances::Parts { base, ..shape }.text());
        }
        if !fitting.is_empty() {
            return None;
        }
        let leaf = bare_path(&shape.base).rsplit("::").next()?.to_owned();
        let mut constructors = Vec::new();
        for id in index.functions.get(&here.class).into_iter().flatten().filter(|id| self.types.function_name(**id).as_deref() == Some(leaf.as_str())) {
            let mut c = self.candidate(*id, around.clone(), false)?;
            c.template.splice(0..0, class.params.iter().cloned());
            constructors.push(c);
        }
        let arguments = |chosen: &Chosen| -> Option<String> {
            let mut scope = around.clone();
            let mut given = Vec::new();
            for p in &class.params {
                let t = match instances::lookup(&chosen.env, &p.name) {
                    Some(Arg::One(t)) => vec![t.clone()],
                    Some(Arg::Pack(all)) => all.clone(),
                    _ if p.pack => Vec::new(),
                    _ if p.default.is_empty() => return None,
                    _ => self.types.arguments(&p.default, &scope, 0),
                };
                scope.env.push((p.name.clone(), if p.pack { Arg::Pack(t.clone()) } else { Arg::One(t.first()?.clone()) }));
                given.extend(t);
            }
            given.iter().all(known).then(|| given.join(","))
        };
        // (whichever constructor it is, when all give the same)
        let found: Vec<Option<String>> = match self.choose(&constructors, args, None, None) {
            Ok(chosen) => vec![arguments(&chosen)],
            Err(left) if left.is_empty() && args.is_empty() => vec![arguments(&Chosen { candidate: blank(Vec::new(), 0, Vec::new(), around.clone()), env: Vec::new() })],
            Err(left) => left.iter().map(arguments).collect(),
        };
        let first = found.first()?.clone()?;
        found.iter().all(|f| f.as_ref() == Some(&first)).then(|| instances::Parts { base: format!("{}<{first}>", shape.base), ..shape }.text())
    }

    /// `T(…)`: the constructor of the class a call names, or the class when it declares none.
    fn construction(&self, written: &str, args: &[Option<Val>]) -> Option<Vec<NodeId>> {
        let t = self.canonical(written).filter(|t| !t.ends_with('*') && t.starts_with("::"))?;
        let t = self.class_arguments(&t, args).unwrap_or(t);
        // `Square(n)`
        if let Some(nodes) = self.types.members.enum_nodes.get(&bare_path(&t)) {
            // (`enum Square : int;` in another header declares it)
            let body = |id: &NodeId| self.types.graph.get_node(*id).is_ok_and(|n| n.properties.contains_key("body_prefix"));
            let mut seen: Vec<NodeId> = nodes.iter().filter(|(_, f)| self.types.view.visible.contains(f)).map(|(id, _)| *id).collect();
            if seen.len() > 1 {
                seen.retain(body);
            }
            return (args.len() == 1 && seen.len() == 1).then_some(seen);
        }
        let here = self.types.instance(&t)?;
        let index = &self.types.members.index;
        let info = index.classes.get(&here.class)?;
        let leaf = bare_path(&t).rsplit("::").next()?.split('@').next()?.to_owned();
        let constructors: Vec<Candidate> = index.functions.get(&here.class).into_iter().flatten().filter(|id| self.types.function_name(**id).as_deref() == Some(leaf.as_str()))
            .map(|id| self.candidate(*id, Scope { path: t.clone(), env: Vec::new() }, false)).collect::<Option<_>>()?;
        if constructors.is_empty() {
            // (`using std::runtime_error::runtime_error;`: the class is what is constructed)
            let outside = !info.bases.is_empty() && self.types.bases(&t, 0).iter().all(|b| b.as_ref().is_some_and(|b| b.starts_with("std::")));
            return (info.known && outside).then(|| vec![here.class]).or_else(|| (info.known && !info.usings.iter().any(|u| { let mut p = u.rsplit("::"); p.next() == p.next() })).then(|| vec![here.class]));
        }
        // one argument of the class itself copies it: the constructor that takes it, or the class when none is written
        if let [only] = args {
            let own = only.as_ref()?.clone().without_const().t;
            if own == t || self.types.derives(&own, &t, 0) {
                let copies: Vec<Candidate> = constructors.iter().filter(|c| c.template.is_empty() && c.params.first().and_then(|p| self.types.canonical(p, &c.scope, 0)).and_then(|p| parts(&p)).is_some_and(|p| p.base == t && p.pointers == 0)).cloned().collect();
                if copies.is_empty() {
                    return Some(vec![here.class]);
                }
                let chosen = self.choose(&copies, args, None, None).ok()?;
                return Some(self.pick(chosen, |id| self.definition(id)));
            }
        }
        let chosen = self.choose(&constructors, args, None, None).ok()?;
        Some(self.pick(chosen, |id| self.definition(id)))
    }

    /// The one of the free functions `all` (named `key`) the arguments choose; Err: the ones they leave. None: one cannot be read.
    /// Whether the function asks something of its template parameters: a `requires` clause, a concept, a type that must exist.
    pub fn asks(&self, id: NodeId) -> bool {
        self.types.graph.get_node(id).is_ok_and(|n| {
            let p = &n.properties;
            p.get_string("cpp_template_signature").is_some_and(|s| s.contains("requires")) || p.get_string_list_compat("cpp_template_parameters").unwrap_or_default().iter().any(|w| {
                let parts: Vec<&str> = w.splitn(4, '|').collect();
                parts.get(3).is_some_and(|of| instances::library_concept(of)) || parts.get(1).is_some_and(|name| name.is_empty()) && parts.get(2).is_some_and(|d| d.starts_with("typename ") && d.contains("::") && d.contains('<'))
            })
        })
    }

    /// The header of the template asks something of its arguments, in any form (`requires`, `enable_if`, a type that may not exist).
    pub fn constrained(&self, id: NodeId) -> bool {
        self.candidate(id, Scope { path: String::new(), env: Vec::new() }, false).is_some_and(|c| c.constrained)
    }

    pub fn among(&self, all: &[NodeId], key: &str, n: usize, written: &Value, exprs: &Value, values: &str) -> Option<Result<NodeId, Vec<NodeId>>> {
        let space = super::target_namespace(key);
        let scope = Scope { path: if space.is_empty() { String::new() } else { format!("::{space}") }, env: Vec::new() };
        let candidates: Vec<Candidate> = all.iter().map(|id| self.candidate(*id, scope.clone(), false)).collect::<Option<_>>()?;
        let args = self.arguments(written, exprs, values, n, 0);
        Some(match self.choose(&candidates, &args, None, None) {
            Ok(chosen) => Ok(chosen.candidate.id),
            Err(left) if left.is_empty() => return None,
            Err(left) => Err(left.iter().map(|c| c.candidate.id).collect()),
        })
    }

    /// `template <> int run<Mode::Fast>()`: the specialization the arguments select, when one is written for the template chosen.
    /// Some(None): none is; None: not known.
    fn specialized(&self, chosen: &Chosen, candidates: &[Candidate]) -> Option<Option<NodeId>> {
        let c = &chosen.candidate;
        if c.template.is_empty() {
            return Some(None);
        }
        let name = self.types.function_name(c.id)?;
        let mut scope = c.scope.clone();
        scope.env.extend(chosen.env.iter().cloned());
        let read = |params: &[String], scope: &Scope| -> Option<Vec<String>> { params.iter().map(|p| self.types.canonical(p, scope, 0).filter(|t| !unsure(t))).collect() };
        let mut found = None;
        for special in candidates.iter().filter(|s| s.special) {
            // `run<Mode::Fast>`: the arguments written after the name
            let signature = self.types.graph.get_node(special.id).ok()?.properties.get_string("signature")?.to_owned();
            let written = signature.find(&format!("{name}<")).and_then(|at| balanced(&signature[at + name.len()..]).map(str::to_owned));
            let same = match written {
                Some(written) => {
                    let given: Vec<String> = c.template.iter().flat_map(|p| match instances::lookup(&chosen.env, &p.name) {
                        Some(Arg::One(t)) => vec![t.clone()],
                        Some(Arg::Pack(all)) => all.clone(),
                        _ => vec!["?".to_owned()],
                    }).collect();
                    let own = self.types.arguments(&written, &special.scope, 0);
                    if own.iter().zip(&given).any(|(a, b)| !unsure(a) && !unsure(b) && a != b) || own.len() > given.len() { false } else if own.iter().chain(&given[..own.len()]).any(|t| unsure(t)) { return None } else { true }
                }
                // `template <> void f(char)`: the parameters are the ones of the template with its arguments
                None => match (read(&special.params, &special.scope), read(&c.params, &scope)) {
                    (Some(a), Some(b)) => a == b,
                    _ => return None,
                },
            };
            if same {
                if found.is_some() {
                    return None;
                }
                found = Some(special.id);
            }
        }
        Some(found)
    }

    /// A free function `leaf` in a namespace not among those of `candidates`.
    fn elsewhere(&self, leaf: &str, candidates: &[Candidate]) -> bool {
        let known: Vec<String> = candidates.iter().map(|c| bare_path(&c.scope.path)).collect();
        if candidates.iter().any(|c| c.member) {
            return false;
        }
        let members = self.types.members;
        // (a function that a macro writes for each type of a client, `DEFINE_ENUM(Color, …)`, adds to the
        // functions the template sees: those stay what it may reach)
        let written = |id: &NodeId| self.types.graph.get_node(*id).is_ok_and(|n| n.properties.get_bool(super::macro_functions::OF_MACRO) == Some(true));
        members.free_functions.iter().chain(members.template_functions.iter())
            .any(|(key, all)| key.rsplit("::").next() == Some(leaf) && !known.iter().any(|k| *k == super::target_namespace(key)) && !all.iter().all(|(id, _)| written(id)))
    }
}

/// `R` of the function type `R(A,B)`.
fn split_result(signature: &str) -> Option<&str> {
    let mut depth = 0i32;
    for (i, c) in signature.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            '(' if depth == 0 => return Some(signature[..i].trim()).filter(|r| !r.is_empty()),
            _ => {}
        }
    }
    None
}

/// `a::B<x::y>::f` -> (`a::B<x::y>`, `f`); `::f` -> (`::`, `f`)
pub(super) fn split_scope(written: &str) -> Option<(String, String)> {
    let (mut depth, mut at) = (0i32, None);
    let bytes = written.as_bytes();
    for i in 0..bytes.len() {
        match bytes[i] {
            b'<' | b'(' => depth += 1,
            b'>' | b')' => depth -= 1,
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => at = Some(i),
            _ => {}
        }
    }
    let at = at?;
    Some((if at == 0 { "::".to_owned() } else { written[..at].to_owned() }, written[at + 2..].trim().to_owned()))
}

/// The explicit arguments of `x.f<A, B>`.
fn template_arguments_of(callee: &str) -> Option<String> {
    let inner = callee.strip_suffix('>')?;
    let (mut depth, mut at) = (1i32, None);
    for (i, c) in inner.char_indices().rev() {
        match c {
            '>' => depth += 1,
            '<' => {
                depth -= 1;
                if depth == 0 {
                    at = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    Some(inner[at? + 1..].to_owned())
}

/// `std::make_pair(std::ref(x), …)` holds a reference.
fn unwrapped(t: String) -> String {
    match library_parts(&t) {
        Some((name, args)) if name == "std::reference_wrapper" && args.len() == 1 => format!("{}&", args[0]),
        _ => t,
    }
}

/// The type of an arithmetic operation between two numbers.
fn usual(a: &str, b: &str) -> Option<String> {
    let (a, b) = (built_in(a)?, built_in(b)?);
    const ORDER: [&str; 11] = ["int", "unsigned int", "long", "int64_t", "unsigned long", "uint64_t", "long long", "unsigned long long", "float", "double", "long double"];
    let place = |t: &str| ORDER.iter().position(|o| *o == t).or_else(|| matches!(t, "bool" | "char" | "signed char" | "unsigned char" | "short" | "unsigned short" | "char8_t").then_some(0));
    let (x, y) = (place(&a)?, place(&b)?);
    // (two types whose sizes depend on the platform)
    if x != y && [x, y].iter().all(|i| (2..8).contains(i)) {
        return None;
    }
    Some(ORDER[x.max(y)].to_owned())
}

/// The rank of the object for a member with the qualifiers `tail`; None when it cannot be called on it.
fn object_rank(object: &Val, tail: &str) -> Option<Rank> {
    let constant = object.constant();
    let tail: String = tail.replace("noexcept", "").replace("override", "").replace("final", "").split_whitespace().collect();
    Some(match tail.as_str() {
        "" => match constant { Some(true) => return None, Some(false) => (EXACT, EXACT), None => (EXACT, NONE) },
        "const" => match constant { Some(true) => (EXACT, EXACT), Some(false) => (BINDING, BINDING), None => (EXACT, BINDING) },
        "&" => match (constant, object.lvalue) { (Some(true), _) | (_, Some(false)) => return None, (Some(false), Some(true)) => (EXACT, EXACT), _ => (EXACT, NONE) },
        // (a value binds to `const &&` before `const &`)
        "const&" => match (constant, object.lvalue) { (Some(true), Some(true)) => (EXACT, EXACT), (_, Some(false)) => (QUALIFIED, QUALIFIED), (Some(false), _) => (BINDING, BINDING), _ => (EXACT, BINDING) },
        "&&" => match (constant, object.lvalue) { (Some(true), _) | (_, Some(true)) => return None, (Some(false), Some(false)) => (EXACT, EXACT), _ => (EXACT, NONE) },
        "const&&" => match object.lvalue { Some(true) => return None, Some(false) => (EXACT, BINDING), None => (EXACT, NONE) },
        _ => (EXACT, NONE),
    })
}

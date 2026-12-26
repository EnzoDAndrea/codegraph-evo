// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Ruby. No type is written, so a receiver is typed only by a construction: a local assigned once
//! from `T.new`, an instance variable every assignment of which builds the same class, a method whose last expression
//! is a construction. Constants are looked up along the lexical nesting, the ancestors, then the top level; a class
//! reopened in several files is one type; prepended modules and constants assigned a value prove nothing.
use crate::outside_names;
use super::*;

pub(super) struct Ruby;

const TYPES: &[&str] = &["class", "module"];
const FUNCTIONS: &[&str] = &["method", "singleton_method", "program"];

fn join(scope: &str, name: &str) -> String {
    if scope.is_empty() { name.to_owned() } else { format!("{scope}::{name}") }
}

fn is_nil(node: Node) -> bool {
    node.kind() == "nil"
}

/// Superclasses and modules of the language, that hold no class a repository names.
const CORE: &[&str] = &["Object", "BasicObject", "Kernel", "Comparable", "Enumerable", "Exception", "StandardError", "RuntimeError", "ArgumentError", "TypeError", "NameError",
    "NoMethodError", "IOError", "EOFError", "IndexError", "KeyError", "RangeError", "NotImplementedError", "ScriptError", "LoadError", "SecurityError", "ZeroDivisionError",
    "FrozenError", "StopIteration", "SystemExit", "Interrupt", "SignalException", "EncodingError", "FiberError", "ThreadError", "LocalJumpError", "FloatDomainError", "RegexpError"];
/// The methods they give, but for those of every object.
const CORE_METHODS: &[&str] = &["clamp", "between?", "message", "full_message", "detailed_message", "backtrace", "backtrace_locations", "set_backtrace", "cause", "exception",
    "all?", "any?", "chain", "chunk", "chunk_while", "collect", "collect_concat", "compact", "count", "cycle", "detect", "drop", "drop_while", "each_cons", "each_entry",
    "each_slice", "each_with_index", "each_with_object", "entries", "filter", "filter_map", "find", "find_all", "find_index", "first", "flat_map", "grep", "grep_v", "group_by",
    "include?", "inject", "lazy", "map", "max", "max_by", "member?", "min", "min_by", "minmax", "minmax_by", "none?", "one?", "partition", "reduce", "reject", "reverse_each",
    "select", "slice_after", "slice_before", "slice_when", "sort", "sort_by", "sum", "take", "take_while", "tally", "to_a", "to_h", "to_set", "uniq", "zip",
    "to_s", "inspect", "hash", "dup", "clone", "freeze", "send", "tap", "then", "itself", "method", "methods", "display", "extend", "class", "object_id"];
/// The methods of an array that add no element: those that give the array itself back keep it only where their value is
/// not used.
const READS: &[&str] = &["map", "collect", "select", "filter", "reject", "find", "detect", "all?", "any?", "none?", "one?", "flat_map", "sum", "count", "partition", "group_by",
    "sort_by", "min_by", "max_by", "min", "max", "find_index", "index", "take_while", "drop_while", "filter_map", "each_with_object", "first", "last", "sample", "reverse", "take",
    "drop", "compact", "uniq", "size", "length", "empty?", "include?", "join", "inspect", "to_s", "sort", "zip", "each_slice", "each_cons", "reduce", "inject", "values_at", "fetch",
    "dig", "at", "slice", "pop", "shift", "delete", "delete_at", "hash", "frozen?", "nil?", "is_a?", "class", "rotate", "tally", "to_h", "to_set"];
const GIVES_ITSELF: &[&str] = &["each", "each_with_index", "each_index", "reverse_each", "clear", "delete_if", "reject!", "select!", "compact!", "reverse!", "sort!", "sort_by!", "shuffle!",
    "uniq!", "keep_if", "freeze"];
const CONDITIONAL: &[&str] = &["if", "unless", "case", "if_modifier", "unless_modifier", "rescue_modifier", "begin", "while", "until", "elsif", "else", "when", "then"];

/// The name a literal symbol or string gives.
fn literal_name(node: Node, src: &Source) -> Option<String> {
    matches!(node.kind(), "simple_symbol" | "string" | "delimited_symbol").then(|| text(node, src).trim_start_matches(':').trim_matches(['"', '\'']).to_owned())
}

/// The code assigns this local.
fn assigns(code: Node, name: &str, src: &Source) -> bool {
    let mut stack = vec![code];
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "assignment" | "operator_assignment") && n.child_by_field_name("left").is_some_and(|l| names_in(l, src, &["identifier"]).iter().any(|x| x == name)) {
            return true;
        }
        stack.extend(named_children(n));
    }
    false
}

/// The value an assignment gives: `x = e`, `x ||= e`; `None` for the other operators.
fn assigned<'t>(node: Node<'t>, src: &Source<'t>) -> Option<Node<'t>> {
    let right = node.child_by_field_name("right")?;
    match node.kind() {
        "assignment" => Some(right),
        "operator_assignment" => node.child_by_field_name("operator").is_some_and(|o| text(o, src) == "||=").then_some(right),
        _ => None,
    }
}

/// The block of `C = Struct.new(…) do … end` or `C = Class.new(B) do … end`, with the base written.
fn class_block<'t>(value: Node<'t>, src: &Source<'t>) -> Option<(Option<Node<'t>>, Option<Node<'t>>)> {
    let receiver = value.child_by_field_name("receiver").filter(|_| value.kind() == "call")?;
    let new = value.child_by_field_name("method").is_some_and(|m| text(m, src) == "new");
    let kind = text(receiver, src).trim_start_matches("::");
    if !new || !matches!(kind, "Struct" | "Class" | "Data") {
        return None;
    }
    let base = value.child_by_field_name("arguments").and_then(|a| a.named_child(0)).filter(|b| kind == "Class" && matches!(b.kind(), "constant" | "scope_resolution"));
    Some((value.child_by_field_name("block").and_then(|b| b.child_by_field_name("body")), base))
}

impl Ruby {
    fn method(&self, node: Node, src: &Source, is_static: bool) -> Option<Method> {
        let name = node.child_by_field_name("name")?;
        // the value of the last statement, when nothing else returns
        let body = node.child_by_field_name("body");
        let mut returns = false;
        let mut stack: Vec<Node> = body.into_iter().collect();
        while let Some(n) = stack.pop() {
            returns |= matches!(n.kind(), "return" | "rescue" | "ensure" | "rescue_modifier");
            stack.extend(named_children(n));
        }
        let last = body.and_then(|b| if b.kind() == "body_statement" { named_children(b).into_iter().rfind(|c| c.kind() != "comment") } else { Some(b) });
        Some(Method {
            name: text(name, src).to_owned(),
            line: line(node),
            name_line: line(name),
            arity: Some((0, usize::MAX)),
            value: last.filter(|_| !returns).map(|l| init_of(self, l, src)).map(|v| match v {
                // an instance variable of the class itself
                Init::Own(f) if is_static || node.kind() == "singleton_method" => Init::Own(format!("self.{f}")),
                v => v,
            }),
            is_static: is_static || node.kind() == "singleton_method",
            has_body: true,
            ..Method::default()
        })
    }

    /// The assignments of instance variables in a method body.
    fn instance_variables(&self, node: Node, src: &Source, out: &mut Vec<Field>) {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if matches!(n.kind(), "assignment" | "operator_assignment") {
                if let Some(left) = n.child_by_field_name("left") {
                    if left.kind() == "instance_variable" {
                        // `@a = @b = T.new`: the innermost value
                        let mut value = assigned(n, src);
                        while let Some(v) = value.filter(|v| v.kind() == "assignment") {
                            value = v.child_by_field_name("right");
                        }
                        if !value.is_some_and(is_nil) {
                            out.push(Field { name: text(left, src).to_owned(), init: Some(value.map_or(Init::Unknown, |v| init_of(self, v, src))), ..Field::default() });
                        }
                    } else if left.kind() != "identifier" {
                        out.extend(names_in(left, src, &["instance_variable"]).into_iter().filter(|_| left.kind() == "left_assignment_list")
                            .map(|name| Field { name, init: Some(Init::Unknown), ..Field::default() }));
                    }
                }
            }
            // variables written by a computed name
            if n.kind() == "call" {
                let first = n.child_by_field_name("arguments").and_then(|a| a.named_child(0));
                let computed = match n.child_by_field_name("method").map(|m| text(m, src)).unwrap_or("") {
                    "instance_variable_set" => first.is_none_or(|a| literal_name(a, src).is_none()),
                    "eval" => n.child_by_field_name("receiver").is_none(),
                    "instance_eval" => first.is_some(),
                    _ => false,
                };
                if computed {
                    out.push(Field { name: "@*".to_owned(), init: Some(Init::Unknown), ..Field::default() });
                }
            }
            if !TYPES.contains(&n.kind()) {
                stack.extend(named_children(n));
            }
        }
    }

    /// The members a class body declares. `private` without arguments holds to the end of the body.
    fn body(&self, node: Node, src: &Source, is_static: bool, d: &mut TypeDecl, nested: &mut Vec<usize>) {
        self.members(node, src, is_static, false, &mut Vis::Public, d, nested);
    }

    #[allow(clippy::too_many_arguments)]
    fn members(&self, node: Node, src: &Source, is_static: bool, conditional: bool, vis: &mut Vis, d: &mut TypeDecl, nested: &mut Vec<usize>) {
        // a name whose method is another one, or none
        let unknown = |name: &str, d: &mut TypeDecl| d.methods.push(Method { name: name.to_owned(), is_static, unknown: true, has_body: true, ..Method::default() });
        for m in named_children(node) {
            match m.kind() {
                "alias" => m.child_by_field_name("name").into_iter().for_each(|n| unknown(text(n, src).trim_start_matches(':'), d)),
                "undef" => named_children(m).into_iter().for_each(|n| unknown(text(n, src).trim_start_matches(':'), d)),
                "identifier" => match text(m, src) {
                    "private" => *vis = Vis::Private,
                    "protected" => *vis = Vis::Protected,
                    "public" => *vis = Vis::Public,
                    _ => {}
                },
                "method" | "singleton_method" => {
                    if m.child_by_field_name("name").is_some_and(|n| text(n, src) == "method_missing") {
                        d.dynamic = true;
                    }
                    let mut fields = Vec::new();
                    self.instance_variables(m, src, &mut fields);
                    if m.kind() == "singleton_method" || is_static {
                        fields.iter_mut().for_each(|f| f.name = format!("self.{}", f.name));
                    }
                    d.fields.extend(fields);
                    // `def C.m`, `def o.m`: a method of another object
                    if m.child_by_field_name("object").is_none_or(|o| o.kind() == "self" || text(o, src) == d.name) {
                        let own = m.kind() == "method";
                        d.methods.extend(self.method(m, src, is_static).map(|x| Method { unknown: conditional, vis: if own { *vis } else { Vis::Public }, ..x }));
                    }
                }
                "singleton_class" => {
                    if let Some(b) = m.child_by_field_name("body") {
                        self.body(b, src, true, d, nested);
                    }
                }
                "call" if m.child_by_field_name("receiver").is_none() => {
                    let name = m.child_by_field_name("method").map(|n| text(n, src)).unwrap_or("");
                    let args = m.child_by_field_name("arguments").map(named_children).unwrap_or_default();
                    match name {
                        "include" if !is_static => {
                            let list: Vec<String> = args.iter().filter(|a| matches!(a.kind(), "constant" | "scope_resolution")).map(|a| text(*a, src).to_owned()).collect();
                            d.dynamic |= list.len() != args.len();
                            d.mixins.splice(0..0, list);
                        }
                        "prepend" | "refine" => d.private = true,
                        "private" | "protected" | "public" | "private_class_method" => {
                            let of = match name { "private" | "private_class_method" => Vis::Private, "protected" => Vis::Protected, _ => Vis::Public };
                            let statics = is_static || name == "private_class_method";
                            let names: Vec<String> = args.iter().filter_map(|a| literal_name(*a, src).or_else(|| a.child_by_field_name("name").map(|n| text(n, src).to_owned()))).collect();
                            self.members_of_arguments(m, src, is_static, conditional, d, nested);
                            d.methods.iter_mut().filter(|x| x.is_static == statics && names.contains(&x.name)).for_each(|x| x.vis = of);
                            continue;
                        }
                        "define_method" | "alias_method" | "undef_method" | "remove_method" | "define_singleton_method" | "delegate" | "def_delegator" | "def_delegators" => {
                            // `alias_method :new, :old`
                            let given = if name == "alias_method" { &args[..args.len().min(1)] } else { &args[..] };
                            let names: Vec<String> = given.iter().filter_map(|a| literal_name(*a, src)).collect();
                            names.iter().for_each(|n| unknown(n, d));
                            d.dynamic |= names.is_empty() || !matches!(name, "alias_method" | "undef_method" | "remove_method" | "define_method");
                        }
                        "class_eval" | "module_eval" | "instance_eval" | "class_exec" | "module_exec" | "eval" | "send" | "public_send" | "__send__" => d.dynamic = true,
                        "attr_reader" | "attr_writer" | "attr_accessor" => {
                            for a in args.iter().filter(|a| a.kind() == "simple_symbol") {
                                let attribute = text(*a, src).trim_start_matches(':').to_owned();
                                let prefix = if is_static { "self." } else { "" };
                                let accessor = Method { line: line(m), name_line: line(m), arity: Some((0, usize::MAX)), is_static, has_body: true, accessor: true, unknown: conditional, vis: *vis, ..Method::default() };
                                if name != "attr_reader" {
                                    // assigned from outside the class
                                    d.fields.push(Field { name: format!("{prefix}@{attribute}"), init: Some(Init::Unknown), ..Field::default() });
                                    d.methods.push(Method { name: format!("{attribute}="), ..accessor.clone() });
                                }
                                if name != "attr_writer" {
                                    d.methods.push(Method { name: attribute.clone(), value: Some(Init::Own(format!("{prefix}@{attribute}"))), ..accessor });
                                }
                            }
                        }
                        _ => {}
                    }
                    // `private def m`
                    self.members_of_arguments(m, src, is_static, conditional, d, nested);
                }
                "class" | "module" => nested.push(m.id()),
                "if" | "unless" | "begin" | "then" | "else" | "elsif" | "case" | "when" | "body_statement" | "if_modifier" | "unless_modifier" => {
                    self.members(m, src, is_static, conditional || CONDITIONAL.contains(&m.kind()) && !(m.kind() == "begin" && child_of_kind(m, &["rescue"]).is_none()), vis, d, nested);
                }
                _ => {}
            }
        }
    }

    fn members_of_arguments(&self, call: Node, src: &Source, is_static: bool, conditional: bool, d: &mut TypeDecl, nested: &mut Vec<usize>) {
        if let Some(a) = call.child_by_field_name("arguments") {
            self.members(a, src, is_static, conditional, &mut Vis::Public, d, nested);
        }
    }

    /// `super` in a method: the method of the same name of the ancestors, with the arguments of the method when none are
    /// written.
    fn super_call<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Ex<'t> {
        let mut n = node;
        while let Some(p) = src.parent(n) {
            if matches!(p.kind(), "method" | "singleton_method") {
                let Some(name) = p.child_by_field_name("name").map(|n| text(n, src).to_owned()) else { return Ex::Other };
                return Ex::Call(Call { receiver: Some(Receiver::Super), name, args: Args::count(0) });
            }
            // `define_method(:m) { super }`
            if matches!(p.kind(), "block" | "do_block" | "class" | "module") {
                return Ex::Other;
            }
            n = p;
        }
        Ex::Other
    }

    /// The bindings of a method's locals; a block's parameters are its own.
    fn scope<'t>(&self, function: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        let mut all: BTreeMap<String, Vec<How<'t>>> = BTreeMap::new();
        let opaque = |names: Vec<String>, all: &mut BTreeMap<String, Vec<How<'t>>>| names.into_iter().for_each(|n| all.entry(n).or_default().push(How::Opaque));
        if let Some(p) = function.child_by_field_name("parameters") {
            opaque(names_in(p, src, &["identifier"]), &mut all);
        }
        let mut stack: Vec<Node<'t>> = if function.kind() == "program" { named_children(function) } else { function.child_by_field_name("body").into_iter().collect() };
        while let Some(n) = stack.pop() {
            match n.kind() {
                "assignment" | "operator_assignment" => {
                    if let Some(left) = n.child_by_field_name("left") {
                        if left.kind() == "identifier" {
                            match assigned(n, src) {
                                // an empty value leaves the type to the other assignment
                                Some(v) if is_nil(v) => {}
                                Some(v) => all.entry(text(left, src).to_owned()).or_default().push(How::Init(v)),
                                None => opaque(vec![text(left, src).to_owned()], &mut all),
                            }
                        } else if left.kind() == "left_assignment_list" {
                            for (i, p) in named_children(left).into_iter().enumerate() {
                                match (p.kind(), n.child_by_field_name("right")) {
                                    ("identifier", Some(r)) if !named_children(left).iter().any(|c| c.kind() == "rest_assignment") => {
                                        all.entry(text(p, src).to_owned()).or_default().push(How::Component(r, i, false));
                                    }
                                    _ => opaque(names_in(p, src, &["identifier"]), &mut all),
                                }
                            }
                        }
                    }
                }
                "exception_variable" => opaque(names_in(n, src, &["identifier"]), &mut all),
                "for" => opaque(n.child_by_field_name("pattern").map(|p| names_in(p, src, &["identifier"])).unwrap_or_default(), &mut all),
                "in_clause" => opaque(n.child_by_field_name("pattern").map(|p| names_in(p, src, &["identifier", "hash_key_symbol"])).unwrap_or_default(), &mut all),
                "match_pattern" | "test_pattern" => opaque(n.child_by_field_name("pattern").map(|p| names_in(p, src, &["identifier", "hash_key_symbol"])).unwrap_or_default(), &mut all),
                _ => {}
            }
            if !matches!(n.kind(), "method" | "singleton_method" | "class" | "module" | "singleton_class") {
                stack.extend(named_children(n));
            }
        }
        all.into_iter().map(|(name, mut hows)| Bind { name, how: if hows.len() == 1 { hows.pop().unwrap_or(How::Opaque) } else { How::Opaque } }).collect()
    }

    /// The type a constant names from a nesting; the depth bounds cyclic superclasses.
    fn constant(&self, ws: &Workspace, name: &str, unit: &Rc<Unit>, outers: &[String], depth: usize) -> Option<Rc<TypeInfo>> {
        let get = |fqn: &str| {
            // a constant assigned a class in this file has no node of its own
            let own = unit.types.iter().position(|t| t.fqn == fqn && t.kind == Kind::Alias);
            if let Some(i) = own {
                return Some(ws.intern(format!("{}#{fqn}", unit.path), || Some(TypeInfo { key: fqn.to_owned(), name: unit.types[i].name.clone(), kind: Kind::Alias, parts: vec![(unit.clone(), i)], extensions: Vec::new() })));
            }
            ws.exists(fqn, false).then(|| ws.by_fqn(fqn, false, true))
        };
        if let Some(absolute) = name.strip_prefix("::") {
            return get(absolute)?;
        }
        for outer in outers {
            if let Some(found) = get(&join(outer, name)) {
                return found;
            }
        }
        // the ancestors of the innermost class
        if let Some(inner) = outers.first().filter(|_| depth < 8) {
            if let Some(Some(t)) = get(inner) {
                for (u, i) in &t.parts {
                    let d = &u.types[*i];
                    for s in d.mixins.iter().chain(&d.supers) {
                        let Some(parent) = self.constant(ws, s, u, &d.outers, depth + 1) else {
                            // an ancestor outside the repository has a constant of that name
                            let first = name.split("::").next().unwrap_or(name);
                            if !CORE.contains(&s.trim_start_matches("::")) && outside_names::declares("ruby", s, first) {
                                return None;
                            }
                            continue;
                        };
                        if parent.key == t.key {
                            continue;
                        }
                        if let Some(found) = get(&join(&parent.key, name)) {
                            return found;
                        }
                    }
                }
            }
        }
        get(name)?
    }
}

/// A local of the function has this name.
fn assigned_here(name: &str, function: Node, src: &Source) -> bool {
    let mut stack = vec![function];
    while let Some(n) = stack.pop() {
        if n.kind() == "assignment" && n.child_by_field_name("left").is_some_and(|l| l.kind() == "identifier" && text(l, src) == name) {
            return true;
        }
        stack.extend(named_children(n));
    }
    false
}

/// `eval(code, b)` where `b` is a local or a constant: not the scope the call stands in.
fn other_binding(call: Node, function: Node, src: &Source) -> bool {
    let Some(second) = call.child_by_field_name("arguments").and_then(|a| a.named_child(1)) else { return false };
    match second.kind() {
        "constant" => true,
        "identifier" => assigned_here(text(second, src), function, src),
        _ => false,
    }
}

/// The names of the methods a block defines, when it does nothing else.
fn only_methods(call: Node, src: &Source) -> Option<Vec<String>> {
    let block = call.child_by_field_name("block")?;
    let body = child_of_kind(block, &["body_statement", "block_body"])?;
    named_children(body).into_iter().filter(|c| c.kind() != "comment").map(|m| (m.kind() == "method").then(|| m.child_by_field_name("name")).flatten().map(|n| text(n, src).to_owned())).collect()
}

impl Syntax for Ruby {
    fn function_value<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Option<Call<'t>> {
        // `method(:f)`, `r.method(:f)`
        if node.kind() != "call" || text(node.child_by_field_name("method")?, src) != "method" {
            return None;
        }
        let arguments = named_children(node.child_by_field_name("arguments")?);
        let [symbol] = arguments[..] else { return None };
        let name = text(symbol, src).strip_prefix(':').filter(|_| symbol.kind() == "simple_symbol")?.to_owned();
        let receiver = Some(node.child_by_field_name("receiver").filter(|r| r.kind() != "self").map_or(Receiver::This, Receiver::Node));
        Some(Call { receiver, name, args: Args::default() })
    }

    fn language(&self) -> &'static str {
        "ruby"
    }

    fn closed_scope(&self, node: Node) -> bool {
        matches!(node.kind(), "method" | "singleton_method" | "class" | "module" | "singleton_class")
    }

    fn may_declare(&self, written: &str, member: &str) -> bool {
        if CORE.contains(&written.trim_start_matches("::")) { CORE_METHODS.contains(&member) } else { outside_names::declares("ruby", written, member) }
    }

    fn universal(&self, written: &str) -> bool {
        CORE.contains(&written.trim_start_matches("::"))
    }

    /// `v.a = x` calls `a=`.
    fn setter<'t>(&self, _member: Node<'t>, name: &str, raw: &str, _src: &Source<'t>) -> Option<String> {
        raw.strip_suffix('=').is_some_and(|r| r == name).then(|| raw.to_owned())
    }

    /// A local first assigned in a block is not known outside it.
    fn reaches<'t>(&self, how: &How<'t>, at: Node<'t>, src: &Source<'t>) -> bool {
        let (How::Init(n) | How::Component(n, ..)) = how else { return true };
        let mut n = *n;
        while let Some(p) = src.parent(n).filter(|p| !self.closed_scope(*p)) {
            if matches!(p.kind(), "block" | "do_block" | "lambda") {
                return p.start_byte() <= at.start_byte() && at.end_byte() <= p.end_byte();
            }
            n = p;
        }
        true
    }

    fn rewrites<'t>(&self, function: Node<'t>, src: &Source<'t>) -> Vec<Rewrite> {
        let mut out = Vec::new();
        let mut stack = vec![function];
        while let Some(n) = stack.pop() {
            let mut change = |variable: Option<&str>, only: Vec<String>| out.push(Rewrite { variable: variable.map(str::to_owned), callee: None, from: n.start_byte(), once: None, only });
            let mut write = |variable: Option<&str>| change(variable, Vec::new());
            let local = |field: &str| n.child_by_field_name(field).filter(|r| r.kind() == "identifier").map(|r| text(r, src));
            match n.kind() {
                "call" => match n.child_by_field_name("method").map(|m| text(m, src)).unwrap_or("") {
                    // `eval(code, b)`: in the scope of another binding
                    "eval" if other_binding(n, function, src) => {}
                    "eval" | "binding" | "local_variable_set" | "class_eval" | "instance_eval" if n.child_by_field_name("receiver").is_none() || n.child_by_field_name("block").is_none() => {
                        write(None);
                    }
                    // `v.instance_eval do def m … end`: the object gets methods of its own, of these names
                    "instance_eval" if only_methods(n, src).is_some() => {
                        if let (Some(v), Some(names)) = (local("receiver"), only_methods(n, src)) {
                            change(Some(v), names);
                        }
                    }
                    "extend" | "instance_eval" | "instance_exec" | "define_singleton_method" | "singleton_class" => local("receiver").into_iter().for_each(|v| write(Some(v))),
                    _ => {}
                },
                "identifier" if text(n, src) == "binding" && !assigned_here("binding", function, src) => write(None),
                "singleton_method" => {
                    if let (Some(v), Some(m)) = (local("object"), n.child_by_field_name("name")) {
                        change(Some(v), vec![text(m, src).to_owned()]);
                    }
                }
                "singleton_class" => local("value").into_iter().for_each(|v| write(Some(v))),
                // `/(?<v>…)/ =~ s`
                "binary" => {
                    if let Some(r) = n.child_by_field_name("left").filter(|l| l.kind() == "regex") {
                        for name in text(r, src).split("(?<").skip(1).filter_map(|p| p.split_once('>')).map(|p| p.0) {
                            write(Some(name));
                        }
                    }
                }
                _ => {}
            }
            stack.extend(named_children(n));
        }
        out
    }

    fn keeps_elements<'t>(&self, used: Node<'t>, src: &Source<'t>) -> Option<bool> {
        if used.kind() != "identifier" {
            return Some(true);
        }
        let Some(parent) = src.parent(used) else { return Some(true) };
        let is = |field: &str| parent.child_by_field_name(field) == Some(used);
        let value_unused = |n: Node<'t>| src.parent(n).is_none_or(|p| matches!(p.kind(), "body_statement" | "block_body" | "program" | "then" | "do" | "else" | "ensure" | "begin"));
        Some(match parent.kind() {
            "assignment" => is("left"),
            "call" if is("receiver") => {
                let method = parent.child_by_field_name("method").map(|m| text(m, src)).unwrap_or("");
                READS.contains(&method) || GIVES_ITSELF.contains(&method) && value_unused(parent)
            }
            "call" => is("method"),
            "element_reference" => is("object") && !src.parent(parent).is_some_and(|p| p.kind().ends_with("assignment") && p.child_by_field_name("left") == Some(parent) || p.kind() == "left_assignment_list"),
            "in" | "return" | "interpolation" | "if" | "unless" | "if_modifier" | "unless_modifier" | "body_statement" | "block_body" | "then" | "block_parameters" | "method" => true,
            "argument_list" => src.parent(parent).is_some_and(|c| c.kind() == "return" || c.kind() == "call" && c.child_by_field_name("receiver").is_none()
                && matches!(c.child_by_field_name("method").map(|m| text(m, src)), Some("puts" | "p" | "pp" | "print" | "raise"))),
            _ => false,
        })
    }

    fn grammar(&self) -> Language {
        codegraph_ruby::tree_sitter_language()
    }

    fn type_kinds(&self) -> &'static [&'static str] {
        TYPES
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

    /// A bare name that is no local is a call on `self`.
    fn names_call_self(&self) -> bool {
        true
    }

    /// The calls on `self` are decided by the Ruby resolver: it knows which stay overridable.
    fn eligible(&self, site: &Value) -> bool {
        matches!(site["reason"].as_str(), Some("dynamic_dispatch" | "external" | "constant_value"))
            && (!matches!(site["receiver"].as_str(), Some("self" | "none")) || matches!(site["rawCallee"].as_str(), Some("new" | "super")) || site["inBlock"].as_bool() == Some(true))
    }

    fn static_context<'t>(&self, node: Node<'t>, src: &Source<'t>) -> bool {
        let mut n = Some(node);
        while let Some(x) = n {
            match x.kind() {
                "singleton_method" => return true,
                "method" => return src.parent(x).and_then(|b| src.parent(b)).is_some_and(|c| c.kind() == "singleton_class"),
                "class" | "module" => return true,
                _ => n = src.parent(x),
            }
        }
        false
    }

    fn unit(&self, root: Node, src: &Source, _path: &str) -> Unit {
        let mut unit = Unit::default();
        // (node, nesting innermost first)
        let mut stack: Vec<(Node, Vec<String>)> = vec![(root, Vec::new())];
        while let Some((n, outers)) = stack.pop() {
            if n.kind() == "assignment" {
                if let (Some(l), Some(r)) = (n.child_by_field_name("left").filter(|l| l.kind() == "constant"), n.child_by_field_name("right")) {
                    let simple = text(l, src).to_owned();
                    let mut d = TypeDecl {
                        fqn: join(outers.first().map_or("", String::as_str), &simple),
                        name: simple.clone(),
                        start: r.start_byte(),
                        line: line(n),
                        name_line: line(l),
                        outers: outers.clone(),
                        superclasses: 1,
                        ..TypeDecl::default()
                    };
                    if matches!(r.kind(), "constant" | "scope_resolution") {
                        // `A = B`: another name of `B`
                        d.kind = Kind::Alias;
                        d.supers.push(text(r, src).to_owned());
                        unit.types.push(d);
                    } else if let Some((body, base)) = class_block(r, src) {
                        d.supers.extend(base.map(|b| text(b, src).to_owned()));
                        // the accessors of a `Struct` are made at run time
                        d.dynamic = base.is_none();
                        if let Some(b) = body {
                            self.body(b, src, false, &mut d, &mut Vec::new());
                        }
                        unit.types.push(d);
                        continue;
                    } else {
                        unit.opaque_types.insert(simple);
                    }
                }
            }
            if !TYPES.contains(&n.kind()) {
                stack.extend(named_children(n).into_iter().map(|c| (c, outers.clone())));
                continue;
            }
            let Some(name) = n.child_by_field_name("name") else { continue };
            let written = text(name, src);
            let fqn = match written.strip_prefix("::") {
                Some(absolute) => absolute.to_owned(),
                None => join(outers.first().map_or("", String::as_str), written),
            };
            let mut d = TypeDecl {
                name: last_segment(&fqn).to_owned(),
                fqn: fqn.clone(),
                kind: if n.kind() == "module" { Kind::Interface } else { Kind::Class },
                start: n.start_byte(),
                line: line(n),
                name_line: line(name),
                outers: outers.clone(),
                superclasses: 1,
                ..TypeDecl::default()
            };
            if let Some(s) = n.child_by_field_name("superclass").and_then(|s| s.named_child(0)) {
                // `class A < Struct.new(:x)`: members made at run time
                if matches!(s.kind(), "constant" | "scope_resolution") { d.supers.push(text(s, src).to_owned()) } else {
                    d.dynamic = true;
                    // its constructor is the one of `Struct`
                    if matches!(text(s, src).split('(').next(), Some("Struct.new" | "Data.define" | "::Struct.new")) && s.child_by_field_name("block").is_none() {
                        d.supers.push("Struct".to_owned());
                    }
                }
            }
            let inner: Vec<String> = std::iter::once(fqn).chain(outers).collect();
            if let Some(b) = n.child_by_field_name("body") {
                self.body(b, src, false, &mut d, &mut Vec::new());
                stack.extend(named_children(b).into_iter().map(|c| (c, inner.clone())));
            }
            unit.types.push(d);
        }
        unit
    }

    fn expr<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Ex<'t> {
        match node.kind() {
            "identifier" => match text(node, src) {
                "new" => Ex::Call(Call { receiver: None, name: "new".to_owned(), args: Args::count(0) }),
                name => Ex::Name(name.to_owned()),
            },
            "constant" | "scope_resolution" => Ex::Type(text(node, src).to_owned()),
            "instance_variable" => Ex::OwnField(text(node, src).to_owned()),
            "self" => Ex::This,
            "nil" => Ex::Nil,
            "conditional" => match (node.child_by_field_name("consequence"), node.child_by_field_name("alternative")) {
                (Some(a), Some(b)) => Ex::Either(vec![a, b]),
                _ => Ex::Other,
            },
            "right_assignment_list" => Ex::Tuple(named_children(node)),
            "array" => Ex::List("Array", named_children(node)),
            "element_reference" => node.child_by_field_name("object").map_or(Ex::Other, Ex::Index),
            "binary" => match (node.child_by_field_name("left"), node.child_by_field_name("operator"), node.child_by_field_name("right")) {
                (Some(l), Some(op), Some(r)) if !matches!(text(op, src), "&&" | "||" | "and" | "or") => Ex::Operator(l, text(op, src).to_owned(), Args::of(vec![r])),
                (Some(l), Some(op), Some(r)) if matches!(text(op, src), "||") => Ex::Either(vec![l, r]),
                _ => Ex::Other,
            },
            "super" => self.super_call(node, src),
            "parenthesized_statements" => match &named_children(node)[..] {
                [one] => Ex::Same(*one),
                _ => Ex::Other,
            },
            "assignment" => node.child_by_field_name("right").map_or(Ex::Other, Ex::Same),
            // `@x ||= e` is `@x`
            "operator_assignment" => match node.child_by_field_name("left") {
                Some(l) if l.kind() == "instance_variable" && assigned(node, src).is_some() => Ex::OwnField(text(l, src).to_owned()),
                _ => Ex::Other,
            },
            "call" => {
                if node.child_by_field_name("method").is_some_and(|m| m.kind() == "super") {
                    return self.super_call(node, src);
                }
                let Some(method) = node.child_by_field_name("method").filter(|m| matches!(m.kind(), "identifier" | "constant")) else { return Ex::Other };
                let args = Args::count(node.child_by_field_name("arguments").map_or(0, |a| a.named_child_count() as usize));
                Ex::Call(Call { receiver: node.child_by_field_name("receiver").map(Receiver::Node), name: text(method, src).to_owned(), args })
            }
            _ => Ex::Other,
        }
    }

    fn call_at<'t>(&self, name: Node<'t>, src: &Source<'t>) -> Option<Node<'t>> {
        if name.kind() == "identifier" && src.parent(name).is_none_or(|p| p.kind() != "call" || p.child_by_field_name("method").is_none_or(|m| m.id() != name.id())) {
            // a bare name, reported because it is no local
            return Some(name);
        }
        if name.kind() == "super" {
            return src.parent(name).filter(|p| p.kind() == "call").or(Some(name));
        }
        src.parent(name).filter(|p| p.kind() == "call" && p.child_by_field_name("method").is_some_and(|m| m.id() == name.id()))
    }

    fn binds<'t>(&self, parent: Node<'t>, child: Node<'t>, src: &Source<'t>) -> Vec<Bind<'t>> {
        // `case o when T then …`
        if parent.kind() == "when" && parent.child_by_field_name("body").is_some_and(|b| b.id() == child.id()) {
            let value = src.parent(parent).filter(|c| c.kind() == "case").and_then(|c| c.child_by_field_name("value")).filter(|v| v.kind() == "identifier");
            let patterns: Vec<Node> = named_children(parent).into_iter().filter(|p| p.kind() == "pattern").filter_map(|p| p.named_child(0)).collect();
            return match (value, &patterns[..]) {
                (Some(v), [p]) if matches!(p.kind(), "constant" | "scope_resolution") && !assigns(child, text(v, src), src) => vec![Bind { name: text(v, src).to_owned(), how: How::Typed(text(*p, src).to_owned(), *p) }],
                _ => Vec::new(),
            };
        }
        if !matches!(parent.kind(), "block" | "do_block" | "lambda") {
            return Vec::new();
        }
        let Some(list) = parent.child_by_field_name("parameters").filter(|p| p.id() != child.id()) else { return Vec::new() };
        let mut out = Vec::new();
        for (i, p) in named_children(list).into_iter().enumerate() {
            if p.kind() == "identifier" && !assigns(child, text(p, src), src) {
                out.push(Bind { name: text(p, src).to_owned(), how: How::Parameter(parent, i) });
            } else {
                out.extend(names_in(p, src, &["identifier"]).into_iter().map(|name| Bind { name, how: How::Opaque }));
            }
        }
        out
    }

    fn function_binds<'t>(&self, node: Node<'t>, src: &Source<'t>) -> Option<Vec<Bind<'t>>> {
        FUNCTIONS.contains(&node.kind()).then(|| self.scope(node, src))
    }

    fn is_library(&self, ty: &str) -> bool {
        ty == "Array"
    }

    fn element(&self, ty: &str) -> Option<usize> {
        (ty == "Array").then_some(0)
    }

    fn item_closure(&self, ty: &str, member: &str) -> bool {
        ty == "Array" && matches!(member, "each" | "map" | "select" | "filter" | "reject" | "find" | "detect" | "all?" | "any?" | "none?" | "flat_map" | "each_with_index"
            | "collect" | "sum" | "count" | "partition" | "group_by" | "sort_by" | "min_by" | "max_by" | "find_index" | "take_while" | "drop_while" | "filter_map" | "each_with_object")
    }

    fn library(&self, ty: &str, member: &str) -> Option<LibraryResult> {
        match member {
            _ if ty != "Array" => None,
            "first" | "last" | "sample" | "find" | "detect" | "pop" | "shift" | "min_by" | "max_by" => Some(LibraryResult::Arg(0, false)),
            "select" | "filter" | "reject" | "reverse" | "sort_by" | "take" | "drop" | "compact" | "uniq" => Some(LibraryResult::Same),
            _ => None,
        }
    }

    fn call_operator(&self, index: bool) -> Option<&'static str> {
        index.then_some("[]")
    }

    fn written(&self, written: &str) -> Option<Written> {
        let t = written.trim();
        let constant = t.trim_start_matches("::").split("::").all(|s| s.starts_with(|c: char| c.is_uppercase()) && s.chars().all(|c| c.is_alphanumeric() || c == '_'));
        constant.then(|| Written { name: t.to_owned(), ..Written::default() })
    }

    fn lookup(&self, ws: &Workspace, name: &str, at: &At, _object: bool) -> Option<Rc<TypeInfo>> {
        self.written(name)?;
        // the qualified name of a declaration of this file
        let declared = at.unit.types.iter().any(|t| t.fqn == name && t.outers == at.outers);
        let t = if declared {
            ws.by_fqn(name, false, true)?
        } else {
            let first = name.trim_start_matches("::").split("::").next()?;
            if at.unit.opaque_types.contains(first) {
                return None;
            }
            self.constant(ws, name, &at.unit, &at.outers, 0)?
        };
        t.parts.iter().all(|(u, i)| !u.types[*i].private).then_some(t)
    }
}

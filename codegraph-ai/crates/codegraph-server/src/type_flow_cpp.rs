// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the C and C++ rules of the common type-flow pass, called from
//! `type_flow.rs`; the requirement of each rule is in its comment.
use super::*;

/// The mark of an enumeration among the argument types.
const ENUMERATION: &str = "enum ";

/// the translation units and the usings each C++ file exports (`name` or `*`).
pub(super) fn cpp_units_of(graph: &CodeGraph) -> (crate::watcher::cpp_bindings::TranslationUnits, HashMap<String, Vec<String>>) {
    let mut exported: HashMap<String, Vec<String>> = HashMap::new();
    for (_, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile) {
        let (Some(p), Some(list)) = (n.properties.get_string("path"), n.properties.get_string_list_compat("cpp_exported_usings")) else { continue };
        exported.insert(p.to_owned(), list.iter().filter_map(|u| u.split('|').nth(1).map(str::to_owned)).collect());
    }
    (crate::watcher::cpp_bindings::TranslationUnits::new(graph), exported)
}

/// C++: a scope written with template arguments, normalised (`ns::T<K, C>::U` → `ns::T::U`).
pub(super) fn cpp_scope(qualified: &str) -> String {
    strip_groups(qualified).replace(' ', "")
}

/// The aliased type of a C++ alias declaration.
pub(super) fn cpp_alias_target(signature: &str, name: &str) -> Option<String> {
    let s = signature.trim().trim_end_matches(';').trim();
    if let Some(rest) = s.strip_prefix("typedef ") {
        let target = rest.trim().strip_suffix(name)?.trim();
        return (!target.is_empty() && !target.contains('(')).then(|| target.to_owned());
    }
    let rest = s.strip_prefix("using ")?.trim().strip_prefix(name)?.trim().strip_prefix('=')?.trim();
    (!rest.is_empty() && !rest.contains('(')).then(|| rest.to_owned())
}

/// is the identifier declared, in the function around it, as a pointer or an array
/// (`const Slice* keys`, `Slice a[3]`)? Then indexing it never calls the class's `operator[]`.
pub(super) fn cpp_declared_indirect(ident: Node, src: &[u8]) -> bool {
    let name = text(ident, src);
    let mut scope = ident;
    while let Some(p) = scope.parent() {
        scope = p;
        if scope.kind() == "function_definition" {
            break;
        }
    }
    if scope.kind() != "function_definition" {
        return false;
    }
    let mut stack = vec![scope];
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "pointer_declarator" | "array_declarator") && n.start_byte() < ident.start_byte() {
            let mut inner = n;
            while let Some(d) = inner.child_by_field_name("declarator") {
                inner = d;
            }
            if inner.kind() == "identifier" && text(inner, src) == name {
                return true;
            }
        }
        if n.kind() != "compound_statement" || n.start_byte() <= ident.start_byte() {
            stack.extend(named_children(n));
        }
    }
    false
}

/// the written type of the variable `name` declared directly in a `namespace ns { … }` of the
/// file (one declaration only; `extern` declarations included, they name the same variable).
pub(super) fn cpp_namespace_variable(at: Node, ns: &str, name: &str, src: &[u8]) -> Option<String> {
    let mut root = at;
    while let Some(p) = root.parent() {
        root = p;
    }
    let mut found: Vec<String> = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "namespace_definition" {
            if n.child_by_field_name("name").is_some_and(|x| text(x, src) == ns) {
                // the members of an anonymous namespace inside `ns` are members of `ns`
                let mut bodies = vec![n.child_by_field_name("body")?];
                let mut decls = Vec::new();
                while let Some(body) = bodies.pop() {
                    for c in named_children(body) {
                        match c.kind() {
                            "declaration" => decls.push(c),
                            "namespace_definition" if c.child_by_field_name("name").is_none() => bodies.extend(c.child_by_field_name("body")),
                            _ => {}
                        }
                    }
                }
                for d in decls {
                    let mut cursor = d.walk();
                    for declarator in d.children_by_field_name("declarator", &mut cursor) {
                        let mut inner = declarator;
                        while let Some(x) = inner.child_by_field_name("declarator") {
                            inner = x;
                        }
                        if inner.kind() == "identifier" && text(inner, src) == name {
                            found.push(text(d.child_by_field_name("type")?, src).to_owned());
                        }
                    }
                }
            }
            continue;
        }
        stack.extend(named_children(n));
    }
    found.dedup();
    let [one] = &found[..] else { return None };
    Some(one.clone())
}

/// a C/C++ implementation file (its classes are visible in it only).
pub(super) fn cpp_source_file(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("");
    matches!(ext, "cc" | "cpp" | "cxx" | "c" | "c++" | "C" | "cu" | "m" | "mm")
}

/// the parameter types and the number of default arguments of a written C++ declaration
/// `R name(T1 a, T2 b = v);` (parameter names and default values dropped).
pub(super) fn cpp_declared_params(signature: &str, name: &str) -> Option<(Vec<String>, usize)> {
    let at = signature.find(&format!("{name}("))? + name.len();
    // the list ends at its closing parenthesis: `<` and `>` are not counted, a default argument may shift
    // or compare (`int size = 16 << 20`, `bool b = a > c`)
    let mut depth = 0i32;
    let mut end = None;
    for (i, c) in signature[at..].char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 && c == ')' {
                    end = Some(at + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = signature[at + 1..end?].trim();
    if inner.is_empty() || inner == "void" {
        return Some((Vec::new(), 0));
    }
    // top-level commas; template brackets count only in a parameter's written type, before its `=`
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut angle = 0i32;
    let mut in_default = false;
    for c in inner.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '<' if !in_default && depth == 0 => angle += 1,
            '>' if !in_default && depth == 0 => angle -= 1,
            '=' if depth == 0 && angle == 0 => in_default = true,
            ',' if depth == 0 && angle == 0 => {
                parts.push(std::mem::take(&mut current));
                in_default = false;
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if depth != 0 || angle != 0 {
        return None;
    }
    parts.push(current);
    let mut defaults = 0;
    let mut types = Vec::new();
    for part in parts {
        let (written, default) = match part.split_once('=') {
            Some((w, _)) => (w.trim().to_owned(), true),
            None => (part.trim().to_owned(), false),
        };
        if default {
            defaults += 1;
        } else if defaults > 0 {
            return None;
        }
        if written.is_empty() || written == "..." {
            return None;
        }
        // drop the parameter name: the last identifier after a type
        let ty = match written.rsplit_once(|c: char| c.is_whitespace() || c == '&' || c == '*') {
            Some((head, last)) if !head.trim().is_empty() && !last.is_empty() && last.chars().all(|c| c.is_alphanumeric() || c == '_')
                && !matches!(last, "int" | "long" | "short" | "char" | "double" | "float" | "bool" | "unsigned" | "signed" | "const") => {
                written[..written.len() - last.len()].trim().to_owned()
            }
            _ => written,
        };
        types.push(ty);
    }
    Some((types, defaults))
}

/// a C++ parameter list compared by the simple type of each parameter.
pub(super) fn cpp_signature_key(params: &[String]) -> Vec<String> {
    params.iter().map(|p| simple_type(p)).collect()
}

/// the C++ parameter count from the recorded parameter types (`(void)` and `()` are zero).
pub(super) fn cpp_arity(f: Family, node: &GraphNode) -> Option<usize> {
    (f == Family::Cpp).then(|| param_types_of(f, node).map(|p| p.len())).flatten()
}

/// no line of the file is a using-directive (`using namespace`) or a using-declaration of `name`.
pub(super) fn cpp_no_using_of(src: &[u8], name: &str) -> bool {
    if name.is_empty() || name.contains("::") {
        return false;
    }
    let Ok(text) = std::str::from_utf8(src) else { return false };
    !text.lines().map(str::trim).any(|line| {
        let Some(rest) = line.strip_prefix("using ") else { return false };
        let rest = rest.trim_end_matches(';').trim();
        rest.starts_with("namespace ") || rest.split('=').next().unwrap_or("").trim().rsplit("::").next().is_some_and(|leaf| leaf.trim() == name)
    })
}

/// the class a using-declaration of the file names for `name` (`using leveldb::Slice;` ->
/// `leveldb::Slice`); none when the file has a using-directive (`using namespace`), which may bring another candidate.
pub(super) fn cpp_using_declaration(src: &[u8], name: &str) -> Option<String> {
    if name.is_empty() || name.contains("::") {
        return None;
    }
    let text = std::str::from_utf8(src).ok()?;
    let mut found = None;
    for line in text.lines().map(str::trim) {
        let Some(rest) = line.strip_prefix("using ") else { continue };
        let rest = rest.trim_end_matches(';').trim();
        if rest.starts_with("namespace ") {
            return None;
        }
        let rest = rest.trim_start_matches("typename ").trim_start_matches("::");
        if rest.contains('=') || rest.contains(' ') {
            continue;
        }
        if rest.rsplit_once("::").is_some_and(|(_, leaf)| leaf == name) {
            if found.as_deref().is_some_and(|f: &str| f != rest) {
                return None;
            }
            found = Some(rest.to_owned());
        }
    }
    found
}

impl<'a> Eval<'a> {
    /// among homonym types, the single one declared in the innermost non-global scope around
    /// the caller (`leveldb::Random` from `leveldb::TEST`, against `testing::internal::Random`). None when the scope
    /// declares several, when a homonym is nested inside that scope (a using-directive could bring it in) or when only
    /// the global scope declares it.
    pub(super) fn cpp_scope_lookup(&self, all: &[TypeFact]) -> Option<TypeFact> {
        let scope_of = |t: &TypeFact| cpp_scope(t.qualified.strip_suffix(t.name.as_str()).unwrap_or("").trim_end_matches(':'));
        let mut prefix = self.owner_scope.clone()?;
        while !prefix.is_empty() {
            let here: Vec<&TypeFact> = all.iter().filter(|t| scope_of(t) == prefix).collect();
            if !here.is_empty() {
                let inner = format!("{prefix}::");
                if here.len() == 1 && !all.iter().any(|t| scope_of(t).starts_with(&inner)) {
                    return Some(here[0].clone());
                }
                return None;
            }
            prefix = prefix.rsplit_once("::").map(|(outer, _)| outer.to_owned()).unwrap_or_default();
        }
        None
    }

    /// C++ aliases: an alias visible here named as the type (`Table`) or as its last qualifier (`Table::Iterator`) is
    /// replaced by the aliased type; at most a few steps, never an alias of itself.
    pub(super) fn cpp_expand(&self, ty: &Ty) -> Option<Ty> {
        let head = ty.qualifier.strip_suffix(ty.name.as_str()).unwrap_or("").trim_end_matches(':');
        // the class written before the alias (`MemTable::Table`) makes a member alias visible
        let before = head.rsplit("::").nth(1).map(|s| strip_groups(s));
        let target = |name: &str| -> Option<Ty> {
            let all = self.facts.cpp_aliases.get(name)?;
            let visible: Vec<&(Option<String>, String, String)> = all.iter()
                .filter(|(outer, _, _)| outer.is_none() || outer.as_deref() == self.owner.as_deref()
                    || outer.as_deref().is_some_and(|o| self.cpp_owner_bases().iter().any(|b| b == o))
                    || (outer.is_some() && outer.as_deref() == before.as_deref()))
                .collect();
            // a namespace-scope alias of the caller's file hides the homonym aliases of other
            // files (a repository may have six `Key` aliases)
            let own: Vec<&(Option<String>, String, String)> = visible.iter().copied()
                .filter(|(outer, _, path)| outer.is_none() && *path == self.ctx.path).collect();
            let visible = if own.is_empty() { visible } else { own };
            let mut targets: Vec<&str> = visible.iter().map(|(_, t, _)| t.as_str()).collect();
            targets.sort();
            targets.dedup();
            let [one] = targets[..] else { return None };
            let t = parse_type(one)?;
            (t.name != name).then_some(t)
        };
        // `qualifier` is the whole written path (`Table::Iterator`): its scope is what precedes the name
        if !head.is_empty() {
            let last = head.rsplit("::").next().unwrap_or(head);
            let base = target(last)?;
            let mut out = ty.clone();
            out.qualifier = format!("{}::{}", base.name, ty.name);
            return Some(out);
        }
        // a member alias of the caller's class (`MemTable::Table`) hides a namespace class
        let member = self.owner.as_deref().is_some_and(|o| self.facts.cpp_aliases.get(&ty.name)
            .is_some_and(|all| all.iter().any(|(outer, _, _)| outer.as_deref() == Some(o.rsplit("::").next().unwrap_or(o)))));
        if !member && self.facts.types.contains_key(&(Family::Cpp, ty.name.clone())) {
            return None;
        }
        let mut out = target(&ty.name)?;
        out.wraps.extend(ty.wraps.iter().cloned());
        Some(out)
    }

    /// (C++): a repository class argument and a repository class parameter (`const T&`, `T*`,
    /// `T`): the same class or a base fits; another class fits only through a converting constructor of the
    /// parameter's class or a conversion operator of the argument's class (then: maybe). Anything else: maybe.
    pub(super) fn cpp_fits(&self, p: &str, a: &ArgType, m: &MethodFact) -> Fit {
        let ArgType::Named(arg_name, arg_node) = a else { return Fit::Maybe };
        // no enumeration converts to another
        if let Some(name) = arg_name.strip_prefix(ENUMERATION) {
            let param = simple_type(p);
            if param == name {
                return Fit::Yes;
            } else if self.facts.cpp_enums.contains_key(&param) {
                return Fit::No;
            }
            // (a class only through a constructor, as below)
        }
        if p.contains('<') || p.contains("&&") {
            return Fit::Maybe;
        }
        // a forward and a reverse standard iterator never convert implicitly into each other
        let p_simple = simple_type(p);
        if arg_node.is_none() && CPP_ITERATOR_KINDS.contains(&arg_name.as_str()) && CPP_ITERATOR_KINDS.contains(&p_simple.as_str()) {
            return if arg_name.contains("reverse") != p_simple.contains("reverse") { Fit::No } else { Fit::Maybe };
        }
        let Some(param) = parse_type(p).and_then(|t| self.resolve_type_at(&t, &m.path, &m.crate_root)) else {
            // (nor to an enumeration)
            if let Some(arg) = arg_node.filter(|_| self.facts.cpp_enums.contains_key(&p_simple)) {
                return if self.cpp_foreign_or_converts(arg) { Fit::Maybe } else { Fit::No };
            }
            // a class converts to a number only through a conversion operator of it or of a base
            if let Some(arg) = arg_node.filter(|_| is_primitive(&p_simple) && !p.contains(['*', '&'])) {
                return if self.cpp_foreign_or_converts(arg) { Fit::Maybe } else { Fit::No };
            }
            return Fit::Maybe;
        };
        let Some(arg) = arg_node else {
            // a foreign class, a primitive or a literal for a repository class: only through a converting constructor
            let ctors = self.facts.methods.get(&(Family::Cpp, param.name.clone())).map(|l| l.iter()
                .filter(|x| x.name == param.name && !x.is_deleted && (x.path == param.path || !cpp_source_file(&x.path) || !cpp_source_file(&param.path)))
                .filter(|x| arity_fits(x, 1)).cloned().collect::<Vec<_>>()).unwrap_or_default();
            let arg_primitive = is_primitive(arg_name) || arg_name == "bool";
            for c in ctors {
                let Some(first) = c.param_types.as_ref().and_then(|t| t.first().cloned()) else { return Fit::Maybe };
                let simple = simple_type(&first);
                if first.contains('<') || simple.len() <= 2 && simple.chars().all(|c| c.is_ascii_uppercase()) {
                    return Fit::Maybe;
                }
                let takes = simple == *arg_name
                    || arg_name == "String" && matches!(simple.as_str(), "char" | "string" | "string_view")
                    || arg_primitive && (is_primitive(&simple) || matches!(simple.as_str(), "bool" | "size_t" | "uint64_t" | "uint32_t" | "int64_t" | "int32_t" | "uint8_t" | "char"));
                if takes {
                    return Fit::Maybe;
                }
            }
            return Fit::No;
        };
        if param.id == *arg || self.is_subtype(*arg, param.id) {
            return Fit::Yes;
        }
        let Some((f, an)) = self.facts.type_of_id.get(arg) else { return Fit::Maybe };
        // conversion operators of the argument's class (and its bases)
        let mut owners = vec![*arg];
        let mut seen = HashSet::new();
        while let Some(id) = owners.pop() {
            if !seen.insert(id) {
                continue;
            }
            let name = self.facts.type_of_id.get(&id).map(|(_, n)| n.clone()).unwrap_or_else(|| an.clone());
            if self.facts.methods.get(&(*f, name)).is_some_and(|l| l.iter().any(|x| x.name.starts_with("operator") && !x.name.starts_with("operator=") && !x.name.starts_with("operator[") && !x.name.starts_with("operator(") && x.name != "operator==" && x.name != "operator!=" && x.name != "operator<")) {
                return Fit::Maybe;
            }
            owners.extend(self.supertypes(id));
        }
        // converting constructors of the parameter's class: one parameter (or more with defaults), not `explicit`
        let ctors = self.facts.methods.get(&(Family::Cpp, param.name.clone())).map(|l| l.iter()
            .filter(|x| x.name == param.name && !x.is_deleted && (x.path == param.path || !cpp_source_file(&x.path) || !cpp_source_file(&param.path)))
            .filter(|x| arity_fits(x, 1)).cloned().collect::<Vec<_>>()).unwrap_or_default();
        for c in ctors {
            let Some(types) = c.param_types.as_ref() else { return Fit::Maybe };
            let Some(first) = types.first() else { continue };
            if first.contains('<') || parse_type(first).map(|t| t.name.len() <= 2).unwrap_or(true) {
                // a template parameter takes anything
                return Fit::Maybe;
            }
            match parse_type(first).and_then(|t| self.resolve_type_at(&t, &c.path, &c.crate_root)) {
                Some(t) if t.id == *arg || self.is_subtype(*arg, t.id) => return Fit::Maybe,
                Some(_) => {}
                // a foreign parameter type (`const char*`, `std::string`) never takes a repository class
                None => {}
            }
        }
        Fit::No
    }

    /// the one definition of a free function `name` callable with `arity` arguments that the call
    /// can see: internal-linkage definitions of its own file, and namespace-scope definitions whose namespace
    /// encloses the call (or the global one).
    /// a source file, the caller's file, or a header some file includes (when includes are known).
    /// The enumeration `written` names, as an argument type.
    pub(super) fn cpp_enumeration(&self, written: &str) -> ArgType {
        let simple = simple_type(written);
        if self.ctx.family == Family::Cpp && self.facts.cpp_enums.contains_key(&simple) && !written.contains(['*', '<']) {
            return ArgType::Named(format!("{ENUMERATION}{simple}"), None);
        }
        ArgType::Unknown
    }

    pub(super) fn cpp_reachable(&self, path: &str) -> bool {
        path == self.ctx.path || cpp_source_file(path) || self.facts.cpp_included.is_empty()
            || self.facts.cpp_included.contains(path.rsplit('/').next().unwrap_or(path))
    }

    pub(super) fn cpp_free_function(&self, name: &str, arity: usize, call: Node) -> Option<MethodFact> {
        let here = self.cpp_here(call);
        if let Some(m) = self.cpp_free_function_in(None, name, arity, call) {
            if self.cpp_type_nearer(name, &m, &here) {
                return None;
            }
            // CPP-10, CPP-11: the functions the arguments' namespaces add take part in the choice
            let mut others = self.cpp_argument_functions(name, arity, call, &here);
            others.retain(|o| o.id != m.id && o.scope != m.scope);
            if others.is_empty() {
                return Some(m);
            }
            let all: Vec<MethodFact> = std::iter::once(m).chain(others).filter(|o| !o.is_signature).collect();
            return self.pick_overload(&all, &call_arguments(call)?);
        }
        None.or_else(|| {
            // a `using ns::f;` of the file is not followed: the reference (scip-clang) names the using-declaration
            // itself as the callee, so the definition it brings in cannot be measured
            // the namespaces of the repository classes of the arguments
            let mut spaces: Vec<String> = Vec::new();
            for arg in call_arguments(call).unwrap_or_default() {
                let ty = self.arg_type(arg);
                if let ArgType::Named(name, None) = &ty {
                    spaces.extend(name.strip_prefix(ENUMERATION).and_then(|n| self.facts.cpp_enums.get(n)).into_iter().flatten().filter(|s| !s.is_empty()).cloned());
                }
                if let ArgType::Named(_, Some(id)) = ty {
                    let Some((f, n)) = self.facts.type_of_id.get(&id) else { continue };
                    let Some(t) = self.facts.types.get(&(*f, n.clone())).and_then(|l| l.iter().find(|t| t.id == id)) else { continue };
                    if t.enclosing.is_some() {
                        continue;
                    }
                    if let Some((space, _)) = cpp_scope(&t.qualified).rsplit_once("::") {
                        spaces.push(space.to_owned());
                    }
                }
            }
            spaces.sort();
            spaces.dedup();
            let found: Vec<MethodFact> = spaces.iter().filter_map(|sp| self.cpp_free_function_in(Some(&format!("::{sp}")), name, arity, call)).collect();
            let [m] = &found[..] else { return None };
            Some(m.clone())
        })
    }

    /// `qualifier::name`: looked up from the innermost enclosing namespace outwards (`test::F` in `leveldb` is
    /// `leveldb::test::F` or `::test::F`); `::q` is absolute.
    pub(super) fn cpp_free_function_in(&self, qualifier: Option<&str>, name: &str, arity: usize, call: Node) -> Option<MethodFact> {
        let all = self.facts.functions.get(&(Family::Cpp, name.to_owned()))?;
        // CPP-05: `n::f` with `n` a namespace alias of the file is decided by the lookup that follows the aliases
        if let Some(first) = qualifier.map(|q| q.trim_start_matches("::").split("::").next().unwrap_or("").trim()).filter(|f| !f.is_empty()) {
            // (nor `T::f` with `T` a parameter of the template)
            if self.cpp_template_parameter(first, call) {
                return None;
            }
            let mut n = call;
            while let Some(parent) = n.parent() {
                if named_children(parent).iter().any(|s| s.kind() == "namespace_alias_definition" && s.start_byte() < call.start_byte()
                    && s.child_by_field_name("name").is_some_and(|a| text(a, self.src) == first)) {
                    return None;
                }
                n = parent;
            }
        }
        // the namespaces around the call, innermost last
        let mut spaces: Vec<String> = Vec::new();
        let mut n = call;
        while let Some(parent) = n.parent() {
            if parent.kind() == "namespace_definition" {
                if let Some(nm) = parent.child_by_field_name("name") {
                    spaces.insert(0, text(nm, self.src).to_owned());
                }
            }
            n = parent;
        }
        let here = spaces.join("::");
        let visible = |m: &&MethodFact| -> bool {
            if m.is_signature || m.is_deleted || !arity_fits(m, arity) {
                return false;
            }
            if m.internal && m.path != self.ctx.path {
                return false;
            }
            let scope = m.scope.clone().unwrap_or_default();
            if let Some(q) = qualifier {
                let q = cpp_scope(q.replace(' ', "").as_str());
                if let Some(absolute) = q.strip_prefix("::") {
                    return scope == absolute;
                }
                let mut prefix = here.clone();
                loop {
                    let full = if prefix.is_empty() { q.clone() } else { format!("{prefix}::{q}") };
                    if scope == full {
                        return true;
                    }
                    match prefix.rsplit_once("::") {
                        Some((outer, _)) => prefix = outer.to_owned(),
                        None if !prefix.is_empty() => prefix.clear(),
                        None => return false,
                    }
                }
            }
            scope.is_empty() || here == scope || here.starts_with(&format!("{scope}::"))
        };
        let defs: Vec<&MethodFact> = all.iter().filter(visible).collect();
        let included: Vec<&MethodFact> = defs.iter().copied().filter(|m| self.cpp_reachable(&m.path)).collect();
        let defs = if included.is_empty() { defs } else { included };
        // the caller's own file first: a definition in another .cc is visible only through a header declaration,
        // and one signature defined twice in a program breaks the one-definition rule
        let same: Vec<&MethodFact> = defs.iter().copied().filter(|m| m.path == self.ctx.path).collect();
        // the own file wins over definitions of the same signature only; overloads of other
        // signatures in other files are compared with the arguments
        let key = |m: &MethodFact| m.param_types.as_ref().map(|p| cpp_signature_key(p));
        let others: Vec<&MethodFact> = defs.iter().copied()
            .filter(|m| m.path != self.ctx.path && (key(m).is_none() || !same.iter().any(|s| key(s).is_some() && key(s) == key(m))))
            .collect();
        let pick: Vec<&MethodFact> = if same.is_empty() { defs } else if others.is_empty() { same } else { same.into_iter().chain(others).collect() };
        match pick.len() {
            1 => Some(pick[0].clone()),
            0 => None,
            _ => {
                // several signatures: the arguments decide (one definition per signature, else open)
                let mut keys: Vec<Option<Vec<String>>> = pick.iter().map(|m| key(m)).collect();
                if keys.iter().any(Option::is_none) {
                    return None;
                }
                keys.sort();
                keys.dedup();
                if keys.len() != pick.len() {
                    return None;
                }
                let found: Vec<MethodFact> = pick.into_iter().cloned().collect();
                let args = call_arguments(call)?;
                self.pick_overload(&found, &args)
            }
        }
    }

    /// Searches the declarations visible at `at`, innermost first, up to the enclosing named function.
    /// What `parent` declares under `name` for its child `child`, among the forms that are no plain declaration.
    pub(super) fn cpp_binding<'t>(&self, parent: Node<'t>, child: Node<'t>, name: &str) -> Option<Lookup<'t>> {
        let src = self.src;
        fn structured(n: Node, name: &str, src: &[u8]) -> bool {
            n.kind() == "structured_binding_declarator" && named_children(n).iter().any(|x| text(*x, src) == name)
                || matches!(n.kind(), "init_declarator" | "reference_declarator" | "declaration")
                    && named_children(n).into_iter().any(|c| structured(c, name, src))
        }
        let declared = |stmt: Node<'t>| -> Option<Lookup<'t>> {
            if structured(stmt, name, src) {
                return Some(Lookup::Shadowed);
            }
            decls(Family::Cpp, stmt, src).into_iter().find(|d| d.name == name).map(Lookup::Found)
        };
        match parent.kind() {
            "if_statement" | "while_statement" | "switch_statement" | "for_statement" | "for_range_loop" | "condition_clause" => {
                let mut pending: Vec<Node<'t>> = named_children(parent).into_iter().filter(|s| s.end_byte() <= child.start_byte()).collect();
                while let Some(n) = pending.pop() {
                    match n.kind() {
                        "condition_clause" | "init_statement" => pending.extend(named_children(n)),
                        "declaration" => {
                            if let Some(found) = declared(n) {
                                return Some(found);
                            }
                        }
                        _ => {}
                    }
                }
                None
            }
            "lambda_expression" if child.kind() != "lambda_capture_specifier" => {
                let captures = named_children(parent).into_iter().find(|c| c.kind() == "lambda_capture_specifier")?;
                let capture = named_children(captures).into_iter().filter(|c| c.kind() == "lambda_capture_initializer")
                    .find(|c| c.child_by_field_name("left").is_some_and(|l| text(l, src) == name))?;
                Some(Lookup::Found(Decl { name: name.to_owned(), ty: None, value: capture.child_by_field_name("right"), constructs: false }))
            }
            _ => named_children(parent).into_iter().rev().filter(|s| s.end_byte() <= child.start_byte())
                .any(|s| s.kind() == "declaration" && structured(s, name, src)).then_some(Lookup::Shadowed),
        }
    }

    /// C++: a variable declared before the function at namespace or file scope, unless a member of the enclosing
    /// class has that name (members hide namespace-scope names).
    pub(super) fn cpp_global<'t>(&self, name: &str, function: Node<'t>) -> Lookup<'t> {
        if let Some(owner) = self.owner.as_deref() {
            if self.facts.graph_fields.contains_key(&(Family::Cpp, owner.to_owned(), name.to_owned())) {
                return Lookup::Missing;
            }
            if let Some(t) = self.owner_ty().and_then(|o| self.resolve_type(&o)) {
                if self.field_type(&t, name, 0).is_some() {
                    return Lookup::Missing;
                }
            }
        }
        let mut child = function;
        while let Some(parent) = child.parent() {
            if matches!(parent.kind(), "declaration_list" | "translation_unit") {
                let preceding = named_children(parent).into_iter().rev().filter(|s| s.end_byte() <= child.start_byte());
                // the members of an anonymous namespace are visible in the enclosing one
                let flat = preceding.flat_map(|s| {
                    let mut out = vec![s];
                    let mut i = 0;
                    while i < out.len() {
                        let n = out[i];
                        if n.kind() == "namespace_definition" && n.child_by_field_name("name").is_none() {
                            if let Some(body) = n.child_by_field_name("body") {
                                out.extend(named_children(body).into_iter().rev());
                            }
                        }
                        i += 1;
                    }
                    out
                });
                if let Some(d) = flat.flat_map(|s| decls(Family::Cpp, s, self.src)).find(|d| d.name == name) {
                    return Lookup::Found(d);
                }
            }
            child = parent;
        }
        Lookup::Missing
    }

    /// `new FileSet(cmp)` / `SequenceNumber(x)` with `FileSet`/`SequenceNumber` an alias of
    /// a type outside the repository (`std::set<…>`, `uint64_t`): the construction is linked to the alias's node when
    /// exactly one alias of that name is visible (a member alias of the caller's class, or a namespace-level alias:
    /// of this file when it is in a source file) and no repository class, function or binding has that name.
    pub(super) fn cpp_alias_construct(&self, name: &str, call: Node) -> Option<Decision> {
        if !matches!(self.find_decl(name, call), Lookup::Missing) || self.facts.types.contains_key(&(Family::Cpp, name.to_owned())) {
            return None;
        }
        let owner = self.owner.as_deref().map(|o| o.rsplit("::").next().unwrap_or(o).to_owned());
        let all = self.facts.cpp_alias_nodes.get(name)?;
        let visible: Vec<&(Option<String>, String, String, NodeId)> = all.iter().filter(|(outer, _, path, _)| match outer {
            Some(o) => owner.as_deref() == Some(o.as_str()),
            None => !cpp_source_file(path) || *path == self.ctx.path,
        }).collect();
        // a member alias of the caller's class hides the namespace ones
        let members: Vec<&&(Option<String>, String, String, NodeId)> = visible.iter().filter(|(outer, _, _, _)| outer.is_some()).collect();
        let (_, target, _, id) = match (&members[..], &visible[..]) {
            ([one], _) => **one,
            ([], [one]) => *one,
            _ => return None,
        };
        let aliased = parse_type(target)?;
        // the aliased type is not a repository type (that construction is decided as the class's)
        if self.resolved(aliased.clone()).and_then(|t| self.resolve_type(&t)).is_some() || self.facts.types.contains_key(&(Family::Cpp, aliased.name.clone())) {
            return None;
        }
        Some(Decision::Edge(*id, "alias_construct"))
    }
}
impl<'a> Eval<'a> {
    /// (CPP-16, CPP-17): whether the C++ name `ty` written in the file `path` can be the repository class
    /// `t`: the class is in a namespace that encloses one the file writes in, or in one a using of the file or of a
    /// header brings; a nested class is named by its simple name only in its file or in a class that has it.
    pub(super) fn cpp_visible(&self, t: &TypeFact, ty: &Ty, path: &str) -> bool {
        if t.path == path {
            return true;
        }
        let whole = cpp_scope(&t.qualified);
        let written = cpp_scope(&ty.qualifier);
        let written = written.trim_start_matches("::");
        let scope = if written.contains("::") {
            // (another spelling, an alias or a dependent name, is judged by the rules that follow)
            let first = written.split("::").next().unwrap_or("");
            if path == self.ctx.path && String::from_utf8_lossy(self.src).lines().any(|l| l.split("namespace ").skip(1)
                .any(|r| r.trim_start().strip_prefix(first).is_some_and(|r| r.trim_start().starts_with('=')))) {
                return true;
            }
            let Some(rest) = whole.strip_suffix(written) else { return true };
            rest.trim_end_matches(':').to_owned()
        } else {
            whole.strip_suffix(t.name.as_str()).unwrap_or("").trim_end_matches(':').to_owned()
        };
        if scope.is_empty() {
            return true;
        }
        if let (Some(outer), false) = (&t.enclosing, written.contains("::")) {
            // a member type: from the classes around the call and their bases, or in the file of the class
            if path != self.ctx.path {
                return self.facts.types.get(&(Family::Cpp, outer.clone())).is_some_and(|all| all.iter().any(|o| o.path == path)) || self.cpp_scope_seen(&scope, path);
            }
        }
        if path == self.ctx.path {
            // (every class of the caller's class name: the class itself is resolved through this very test)
            if let Some(owner) = self.owner.as_deref().map(|o| o.rsplit("::").next().unwrap_or(o)) {
                let mut level: Vec<NodeId> = self.facts.types.get(&(Family::Cpp, owner.to_owned())).into_iter().flatten().map(|t| t.id).collect();
                let mut seen: HashSet<NodeId> = HashSet::new();
                while let Some(id) = level.pop() {
                    if seen.insert(id) {
                        // (the name of a base is a name of the class)
                        if id == t.id || t.enclosing.is_some() && self.facts.type_of_id.get(&id).map(|(_, n)| n) == t.enclosing.as_ref() {
                            return true;
                        }
                        level.extend(self.facts.supers.get(&id).into_iter().flatten().copied());
                    }
                }
            }
        }
        self.cpp_scope_seen(&scope, path)
    }

    /// The class `t` is in a namespace around the caller, or in one a using brings.
    pub(super) fn cpp_visible_from_call(&self, t: &TypeFact) -> bool {
        let whole = cpp_scope(&t.qualified);
        let scope = whole.strip_suffix(t.name.as_str()).unwrap_or("").trim_end_matches(':');
        scope.is_empty() || self.cpp_scope_in(scope, &self.ctx.path, false)
    }

    /// The names of the namespace or class `scope` are visible in `path`.
    fn cpp_scope_seen(&self, scope: &str, path: &str) -> bool {
        self.cpp_scope_in(scope, path, true)
    }

    fn cpp_scope_in(&self, scope: &str, path: &str, anywhere: bool) -> bool {
        let within = |inner: &str| inner == scope || inner.strip_prefix(scope).is_some_and(|rest| rest.starts_with("::"));
        if path == self.ctx.path && self.owner_scope.as_deref().is_some_and(within) {
            return true;
        }
        if anywhere && self.facts.cpp_file_scopes.get(path).is_some_and(|all| all.iter().any(|s| within(s))) {
            return true;
        }
        // a using-directive or using-declaration names the scope from the namespace it is written in outwards
        let named = |written: &str| {
            let written = written.trim_start_matches("::");
            scope == written || scope.ends_with(&format!("::{written}")) || written.strip_prefix(scope).is_some_and(|rest| rest.starts_with("::"))
                || written.rsplit_once("::").is_some_and(|(space, _)| scope == space || scope.ends_with(&format!("::{space}")))
        };
        if self.facts.cpp_usings.iter().filter(|(file, _)| *file == path || !cpp_source_file(file)).any(|(_, all)| all.iter().any(|(_, w)| named(w))) {
            return true;
        }
        // (a using inside a function or a class is in the text only)
        path == self.ctx.path && String::from_utf8_lossy(self.src).lines().filter_map(|l| l.trim().strip_prefix("using "))
            .any(|rest| named(&cpp_scope(rest.trim_start_matches("namespace ").split([';', '=']).next().unwrap_or("").trim())))
    }

    /// The simple names of the bases of the caller's class (of every class of its name).
    fn cpp_owner_bases(&self) -> Vec<String> {
        let Some(owner) = self.owner.as_deref().map(|o| o.rsplit("::").next().unwrap_or(o)) else { return Vec::new() };
        let mut pending: Vec<NodeId> = self.facts.types.get(&(Family::Cpp, owner.to_owned())).into_iter().flatten().map(|t| t.id).collect();
        let mut seen: HashSet<NodeId> = pending.iter().copied().collect();
        let mut out = Vec::new();
        while let Some(id) = pending.pop() {
            for base in self.facts.supers.get(&id).into_iter().flatten().filter(|b| seen.insert(**b)) {
                out.extend(self.cpp_fact(*base).map(|t| t.name));
                pending.push(*base);
            }
        }
        out
    }

    /// R2-CPP-01, -03: the type a block around `at` gives to the name `name`: Some(None) for a form not read.
    pub(super) fn cpp_block_type(&self, name: &str, at: Node) -> Option<Option<String>> {
        let mut child = at;
        while let Some(parent) = child.parent() {
            if matches!(parent.kind(), "function_definition" | "translation_unit" | "declaration_list" | "field_declaration_list") {
                return None;
            }
            if parent.kind() == "compound_statement" {
                let before = named_children(parent).into_iter().rev().filter(|s| s.end_byte() <= child.start_byte()
                    && !matches!(s.kind(), "declaration" if s.child_by_field_name("type").is_none_or(|t| t.child_by_field_name("body").is_none())));
                for s in before {
                    if cpp_introduces(s, name, self.src) {
                        // (a local class is found by its name and its place)
                        if !matches!(s.kind(), "alias_declaration" | "type_definition" | "using_declaration") {
                            return None;
                        }
                        return Some(match s.kind() {
                            "alias_declaration" => s.child_by_field_name("type").map(|t| text(t, self.src).to_owned()),
                            "type_definition" => s.child_by_field_name("declarator").filter(|d| d.kind() == "type_identifier")
                                .and_then(|_| s.child_by_field_name("type")).map(|t| text(t, self.src).to_owned()),
                            "using_declaration" => Some(text(s, self.src).trim_start_matches("using").trim_end_matches(';').trim().to_owned()),
                            _ => None,
                        });
                    }
                }
            }
            child = parent;
        }
        None
    }

    /// `name` is a parameter of a template around `at`.
    pub(super) fn cpp_template_parameter(&self, name: &str, at: Node) -> bool {
        let mut n = at;
        while let Some(parent) = n.parent() {
            if parent.kind() == "template_declaration"
                && parent.child_by_field_name("parameters").is_some_and(|h| named_children(h).iter().any(|p| cpp_introduces(*p, name, self.src))) {
                return true;
            }
            n = parent;
        }
        false
    }

    /// The names of the template parameters a file declares.
    fn cpp_parameters_of(&self, path: &str) -> std::rc::Rc<HashSet<String>> {
        let known = self.decl_files.borrow().cpp_parameters.get(path).cloned();
        known.unwrap_or_else(|| {
            let source = if path == self.ctx.path { String::from_utf8_lossy(self.src).into_owned() } else { std::fs::read_to_string(path).unwrap_or_default() };
            let mut out = HashSet::new();
            for (at, _) in source.match_indices("template") {
                let rest = source[at + 8..].trim_start();
                let Some(rest) = rest.strip_prefix('<') else { continue };
                let (mut depth, mut end) = (1i32, rest.len().min(2000));
                for (i, c) in rest.char_indices().take(2000) {
                    depth += i32::from(c == '<') - i32::from(c == '>');
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                while !rest.is_char_boundary(end) {
                    end -= 1;
                }
                for p in cpp_arguments(&rest[..end]) {
                    let p = p.split('=').next().unwrap_or("");
                    if let Some(name) = p.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).last() {
                        out.insert(name.to_owned());
                    }
                }
            }
            let out = std::rc::Rc::new(out);
            self.decl_files.borrow_mut().cpp_parameters.insert(path.to_owned(), out.clone());
            out
        })
    }

    /// LOST-CPP-02: `using std::swap; swap(x, y)`: a function the namespaces of the arguments give for exactly their types is
    /// better than the library's template.
    pub(super) fn cpp_after_block_using(&self, name: &str, arity: usize, call: Node) -> Option<MethodFact> {
        let mut child = call;
        let mut using = false;
        while let Some(parent) = child.parent() {
            if parent.kind() == "compound_statement" {
                if let Some(s) = named_children(parent).into_iter().rev().find(|s| s.end_byte() <= child.start_byte() && cpp_introduces(*s, name, self.src)) {
                    using = s.kind() == "using_declaration" && text(s, self.src).trim_start_matches("using").trim().trim_start_matches("::").starts_with("std::");
                    break;
                }
            }
            child = parent;
        }
        if !using {
            return None;
        }
        let found = self.cpp_argument_functions(name, arity, call, &self.cpp_here(call));
        let defined: Vec<MethodFact> = found.into_iter().filter(|m| !m.is_signature).collect();
        let args = call_arguments(call)?;
        let [one] = &defined[..] else { return self.pick_overload(&defined, &args) };
        let kinds: Vec<ArgType> = args.iter().map(|a| self.arg_type(*a)).collect();
        one.param_types.as_ref()?.iter().zip(&kinds).all(|(p, a)| matches!(self.cpp_fits(p, a, one), Fit::Yes)).then(|| one.clone())
    }

    /// the type aliases the function around the call declares, for the template arguments written there.
    pub(super) fn cpp_note_aliases(&self, call: Node) {
        let mut function = call;
        while function.kind() != "function_definition" {
            let Some(parent) = function.parent() else { return };
            function = parent;
        }
        if self.memo.borrow().local_aliases.0 == function.id() {
            return;
        }
        let mut found: HashMap<String, Vec<String>> = HashMap::new();
        let mut pending: Vec<Node> = function.child_by_field_name("body").into_iter().collect();
        while let Some(n) = pending.pop() {
            let named = match n.kind() {
                "alias_declaration" => n.child_by_field_name("name"),
                "type_definition" => n.child_by_field_name("declarator").filter(|d| d.kind() == "type_identifier"),
                // (statements only)
                "compound_statement" | "if_statement" | "else_clause" | "for_statement" | "while_statement" | "for_range_loop" | "case_statement" | "switch_statement"
                    | "do_statement" | "try_statement" | "catch_clause" | "preproc_if" | "preproc_ifdef" | "preproc_else" => {
                    pending.extend(named_children(n));
                    None
                }
                _ => None,
            };
            if let (Some(name), Some(target)) = (named, n.child_by_field_name("type")) {
                found.entry(text(name, self.src).to_owned()).or_default().push(text(target, self.src).split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
        self.memo.borrow_mut().local_aliases = (function.id(), found);
    }

    /// The specialization of a class template that the arguments written for it select: the members of the primary template
    /// are then not the ones used. None: none can; Some(None): it is not known which.
    /// `primaries`: the primary templates the name may be (a specialization is in the namespace of its own).
    pub(super) fn cpp_specialization(&self, name: &str, written: &str, primaries: &[TypeFact]) -> Option<Option<TypeFact>> {
        let all = self.facts.cpp_specialized.get(name)?;
        let scope = |t: &TypeFact| {
            let whole = cpp_scope(&t.qualified);
            whole.rsplit_once("::").map(|(scope, _)| scope.to_owned()).unwrap_or_default()
        };
        let scopes: Vec<String> = primaries.iter().map(scope).collect();
        let mine: Vec<&(NodeId, (String, Vec<String>))> = all.iter()
            .filter(|(id, _)| scopes.is_empty() || self.cpp_fact(*id).is_none_or(|t| scopes.contains(&scope(&t)))).collect();
        if mine.is_empty() {
            return None;
        }
        let depth = self.memo.borrow().alias_depth;
        if depth >= 4 {
            return Some(None);
        }
        self.memo.borrow_mut().alias_depth = depth + 1;
        let dependent = |text: &str, path: &str| {
            let (there, here) = (self.cpp_parameters_of(path), self.cpp_parameters_of(&self.ctx.path));
            text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).any(|w| there.contains(w) || here.contains(w))
        };
        let named = |text: &str, path: &str| -> CppName {
            // (`typename T::type`, `N - 1`: an argument that depends on a parameter)
            let Some(ty) = parse_type(text) else { return if dependent(text, path) { CppName::Parameter } else { CppName::Unknown } };
            if let Some(t) = self.resolve_type_at(&ty, path, &self.ctx.crate_root) {
                return CppName::Class(cpp_scope(&t.qualified));
            }
            match self.cpp_expand(&ty) {
                Some(target) if ty.args.is_empty() && !text.contains('<') => CppName::Alias(if target.qualifier.is_empty() { target.name } else { target.qualifier }),
                // (in a template a parameter stands for no type in particular: the primary template, as a compiler reads it)
                _ if !text.contains('<') && self.facts.cpp_aliases.get(&ty.name).is_some_and(|all| all.len() > 1 && all.iter().all(|(outer, ..)| outer.is_none())) => {
                    CppName::Aliases(self.facts.cpp_aliases[&ty.name].iter().map(|(_, target, _)| target.clone()).collect())
                }
                _ if dependent(text, path) => CppName::Parameter,
                _ => CppName::Unknown,
            }
        };
        let entries: Vec<(String, Vec<String>)> = mine.iter().map(|(_, one)| one.clone()).collect();
        let picked = cpp_select(&entries, written, &|i, text| {
            let path = self.cpp_fact(mine[i].0).map(|t| t.path).unwrap_or_default();
            named(text, &path)
        }, &|text| {
            let local = self.memo.borrow().local_aliases.1.get(text).cloned();
            match local.as_deref() {
                Some([target]) if target != text => CppName::Alias(target.clone()),
                _ => named(text, &self.ctx.path),
            }
        });
        self.memo.borrow_mut().alias_depth = depth;
        match picked {
            // (a template without a body of its own is its one specialization)
            Some(None) if primaries.is_empty() && mine.len() == 1 => Some(self.cpp_fact(mine[0].0)),
            None if primaries.is_empty() && mine.len() == 1 && !mine[0].1 .1.is_empty() => Some(self.cpp_fact(mine[0].0)),
            Some(Some(i)) => Some(self.cpp_fact(mine[i].0)),
            Some(None) => Some(None),
            None => None,
        }
    }

    /// The members `named` of a class template or of a specialization `t` of it: the ones written in the bodies of the others
    /// are not `t`'s; one defined outside every body is of a class not known here.
    pub(super) fn cpp_of_specialization(&self, t: &TypeFact, named: Vec<MethodFact>) -> Vec<MethodFact> {
        let Some(all) = self.facts.cpp_specialized.get(&t.name) else { return named };
        let inside = |m: &MethodFact, t: &TypeFact| m.path == t.path && m.line.is_some_and(|l| t.line_start <= l && l <= t.line_end);
        let mut family: Vec<TypeFact> = all.iter().filter_map(|(id, _)| self.cpp_fact(*id)).collect();
        family.extend(self.facts.types.get(&(Family::Cpp, t.name.clone())).into_iter().flatten().cloned());
        named.into_iter().filter(|m| inside(m, t) || !family.iter().any(|x| x.id != t.id && inside(m, x))).collect()
    }

    /// (CPP-01, 02, 03, 14): the unqualified lookup of `name` from `call` ends before the namespaces: a
    /// block, a template header, a class around the call or one of its bases declares the name, or a base outside the
    /// repository is known to have such a member.
    pub(super) fn cpp_name_hidden(&self, name: &str, call: Node) -> bool {
        self.cpp_block_hides(name, call, true) || self.cpp_class_hides(name)
    }

    /// The part of [`Self::cpp_name_hidden`] read around the call: blocks, template headers and (`members`) class bodies.
    pub(super) fn cpp_block_hides(&self, name: &str, call: Node, members: bool) -> bool {
        let src = self.src;
        let mut child = call;
        while let Some(parent) = child.parent() {
            match parent.kind() {
                "declaration_list" | "translation_unit" => {}
                "template_declaration" => {
                    let header = parent.child_by_field_name("parameters");
                    if header.is_some_and(|h| named_children(h).iter().any(|p| cpp_introduces(*p, name, src))) {
                        return true;
                    }
                }
                "field_declaration_list" => {
                    if members && named_children(parent).iter().any(|s| s.id() != child.id() && cpp_introduces(*s, name, src)) {
                        return true;
                    }
                }
                _ => {
                    if named_children(parent).iter().any(|s| s.end_byte() <= child.start_byte() && cpp_introduces(*s, name, src)) {
                        return true;
                    }
                }
            }
            child = parent;
        }
        false
    }

    /// The part of [`Self::cpp_name_hidden`] of the caller's class, its bases and the classes around it.
    fn cpp_class_hides(&self, name: &str) -> bool {
        let Some(owner) = self.owner_ty().and_then(|o| self.resolve_type(&o)) else { return false };
        let mut pending: Vec<(TypeFact, bool)> = vec![(owner, false)];
        let mut seen: HashSet<NodeId> = HashSet::new();
        while let Some((t, base)) = pending.pop() {
            if !seen.insert(t.id) {
                continue;
            }
            let nested = self.facts.types.get(&(Family::Cpp, name.to_owned())).is_some_and(|all| all.iter().any(|x| x.enclosing.as_deref() == Some(t.name.as_str())
                && cpp_scope(&x.qualified) == format!("{}::{name}", cpp_scope(&t.qualified))));
            let alias = self.facts.cpp_aliases.get(name).is_some_and(|all| all.iter().any(|(outer, _, path)| outer.as_deref() == Some(t.name.as_str()) && *path == t.path));
            let field = self.facts.graph_fields.contains_key(&(Family::Cpp, t.name.clone(), name.to_owned()))
                && (self.facts.types.get(&(Family::Cpp, t.name.clone())).is_none_or(|all| all.len() == 1)
                    || self.class_fields(&t).iter().any(|(n, _, _)| n == name));
            let member = name != t.name && self.facts.cpp_member_names.get(&t.id).is_some_and(|all| all.iter().any(|n| n == name));
            if member || nested || alias || field || !self.own_methods(&t, name, None, false).is_empty() {
                return true;
            }
            if self.facts.cpp_foreign_bases.get(&t.id).is_some_and(|all| all.iter().any(|b| foreign_member(b, name))) {
                return true;
            }
            let template = self.facts.cpp_templates.contains(&t.id);
            for id in self.supertypes(t.id) {
                // the members of a base that depends on the template's parameters are not found by an unqualified name
                if template && self.facts.cpp_templates.contains(&id) {
                    continue;
                }
                if let Some(fact) = self.cpp_fact(id) {
                    pending.push((fact, true));
                }
            }
            // the classes around a nested class
            if let (Some(outer), false) = (&t.enclosing, base) {
                let whole = cpp_scope(&t.qualified);
                let around = whole.rsplit_once("::").map(|(o, _)| o.to_owned()).unwrap_or_default();
                if let Some(fact) = self.facts.types.get(&(Family::Cpp, outer.clone())).and_then(|all| all.iter().find(|x| cpp_scope(&x.qualified) == around)) {
                    pending.push((fact.clone(), false));
                }
            }
        }
        false
    }

    pub(super) fn cpp_fact(&self, id: NodeId) -> Option<TypeFact> {
        let (f, name) = self.facts.type_of_id.get(&id)?;
        self.facts.types.get(&(*f, name.clone()))?.iter().find(|t| t.id == id).cloned()
    }

    /// CPP-13: the class template `t` has `name` only from a base that depends on its parameters: an unqualified call in a
    /// member of `t` never finds it ([temp.dep]).
    pub(super) fn cpp_from_dependent_base(&self, t: &TypeFact, name: &str) -> bool {
        self.ctx.family == Family::Cpp && self.facts.cpp_templates.contains(&t.id) && self.own_methods(t, name, None, false).is_empty()
            && self.supertypes(t.id).iter().any(|id| self.facts.cpp_templates.contains(id)
                && self.cpp_fact(*id).is_some_and(|base| self.lookup(&base, name, None, false).is_some() || !self.own_methods(&base, name, None, false).is_empty()))
    }

    /// The class, or a base of it, has a conversion operator or a base outside the repository.
    fn cpp_foreign_or_converts(&self, class: NodeId) -> bool {
        let mut pending = vec![class];
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if self.facts.cpp_foreign_bases.contains_key(&id) {
                return true;
            }
            if let Some((f, name)) = self.facts.type_of_id.get(&id) {
                if self.facts.methods.get(&(*f, name.clone())).is_some_and(|all| all.iter().any(|m| m.name.strip_prefix("operator").is_some_and(|r| r.starts_with(' ')))) {
                    return true;
                }
            }
            pending.extend(self.supertypes(id));
        }
        false
    }

    /// CPP-15: a class or alias `name` of a namespace around the call that is inside the scope of the function found.
    fn cpp_type_nearer(&self, name: &str, function: &MethodFact, here: &str) -> bool {
        let scope = function.scope.clone().unwrap_or_default();
        self.facts.types.get(&(Family::Cpp, name.to_owned())).is_some_and(|all| all.iter().any(|t| {
            let at = cpp_scope(&t.qualified);
            let at = at.strip_suffix(name).unwrap_or("").trim_end_matches(':');
            t.enclosing.is_none() && at.len() > scope.len() && (here == at || here.starts_with(&format!("{at}::")))
                && (t.path == self.ctx.path || !cpp_source_file(&t.path)) && self.cpp_reachable(&t.path)
        }))
    }

    /// CPP-10, CPP-11: the functions `name` of the namespaces of the arguments' classes (and of their bases) that take
    /// `arity` arguments, apart from the ones the unqualified lookup sees from namespace `here`.
    fn cpp_argument_functions(&self, name: &str, arity: usize, call: Node, here: &str) -> Vec<MethodFact> {
        let Some(all) = self.facts.functions.get(&(Family::Cpp, name.to_owned())) else { return Vec::new() };
        let mut pending: Vec<NodeId> = call_arguments(call).unwrap_or_default().into_iter()
            .filter_map(|arg| match self.arg_type(arg) { ArgType::Named(_, id) => id, _ => None }).collect();
        let mut seen: HashSet<NodeId> = HashSet::new();
        let mut scopes: HashSet<String> = HashSet::new();
        // also the namespace of an enumeration
        for arg in call_arguments(call).unwrap_or_default() {
            if let ArgType::Named(name, None) = self.arg_type(arg) {
                scopes.extend(name.strip_prefix(ENUMERATION).and_then(|n| self.facts.cpp_enums.get(n)).into_iter().flatten().cloned());
            }
        }
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(t) = self.cpp_fact(id) else { continue };
            let mut whole = cpp_scope(&t.qualified);
            // a friend defined in the class is recorded in the class or in its namespace
            scopes.insert(whole.clone());
            if let Some((outer, _)) = whole.rsplit_once("::") {
                whole = outer.to_owned();
                scopes.insert(whole.clone());
                if t.enclosing.is_some() {
                    if let Some((outer, _)) = whole.rsplit_once("::") {
                        scopes.insert(outer.to_owned());
                    }
                }
            }
            pending.extend(self.supertypes(id));
        }
        all.iter().filter(|m| !m.is_deleted && arity_fits(m, arity)).filter(|m| {
            // (a function of another source file is seen through its declaration in a header only)
            if m.path != self.ctx.path && (m.internal || cpp_source_file(&m.path)) {
                return false;
            }
            let scope = m.scope.clone().unwrap_or_default();
            !scope.is_empty() && scopes.contains(&scope) && scope != here && !here.starts_with(&format!("{scope}::"))
        }).cloned().collect()
    }

    /// The namespaces around `call`, as `a::b`.
    fn cpp_here(&self, call: Node) -> String {
        let mut spaces: Vec<String> = Vec::new();
        let mut n = call;
        while let Some(parent) = n.parent() {
            if parent.kind() == "namespace_definition" {
                if let Some(name) = parent.child_by_field_name("name") {
                    spaces.insert(0, text(name, self.src).to_owned());
                }
            }
            n = parent;
        }
        spaces.join("::")
    }

    /// An edge of an earlier resolver to the free function `target`, whose name the repository also declares elsewhere, holds:
    /// no nearer declaration hides it, no macro replaces it and the arguments bring no other function.
    pub(super) fn cpp_edge_holds(&self, name: &str, arity: usize, call: Node, target: NodeId) -> bool {
        if self.cpp_name_hidden(name, call) || !matches!(self.find_decl(name, call), Lookup::Missing) {
            return false;
        }
        let Some(function) = self.facts.functions.get(&(Family::Cpp, name.to_owned())).and_then(|all| all.iter().find(|m| m.id == target)) else { return true };
        let here = self.cpp_here(call);
        !self.cpp_type_nearer(name, function, &here) && self.cpp_argument_functions(name, arity, call, &here).iter()
            .all(|m| m.id == target || m.scope == function.scope)
    }

}

/// The declaration `n` (of a block, a class body or a template header) introduces `name`, not as a function.
fn cpp_introduces(n: Node, name: &str, src: &[u8]) -> bool {
    let is = |x: Option<Node>| x.is_some_and(|x| text(x, src) == name);
    let specifier = |n: Node| matches!(n.kind(), "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier") && n.child_by_field_name("body").is_some();
    match n.kind() {
        "alias_declaration" => is(n.child_by_field_name("name")),
        "type_definition" => {
            let mut cursor = n.walk();
            let all: Vec<Node> = n.children_by_field_name("declarator", &mut cursor).collect();
            all.into_iter().any(|d| {
                let mut pending = vec![d];
                while let Some(x) = pending.pop() {
                    if x.kind() == "type_identifier" && text(x, src) == name {
                        return true;
                    }
                    pending.extend(x.child_by_field_name("declarator").into_iter().chain((x.kind() == "parenthesized_declarator").then(|| named_children(x)).into_iter().flatten()));
                }
                false
            })
        }
        "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => specifier(n) && is(n.child_by_field_name("name")),
        "declaration" | "field_declaration" => {
            n.child_by_field_name("type").is_some_and(|t| specifier(t) && (is(t.child_by_field_name("name"))
                // (the members of an anonymous union are members of the class around it)
                || t.child_by_field_name("name").is_none() && n.child_by_field_name("declarator").is_none()
                    && t.child_by_field_name("body").is_some_and(|b| named_children(b).iter().any(|m| cpp_introduces(*m, name, src)))))
                || decls(Family::Cpp, n, src).iter().any(|d| d.name == name)
        }
        "using_declaration" => {
            let written = text(n, src).trim_end_matches(';').trim().to_owned();
            !written.contains("namespace ") && written.rsplit("::").next().is_some_and(|leaf| leaf.trim() == name)
        }
        "type_parameter_declaration" | "variadic_type_parameter_declaration" | "optional_type_parameter_declaration" => {
            named_children(n).into_iter().find(|c| c.kind() == "type_identifier").is_some_and(|c| text(c, src) == name)
        }
        "parameter_declaration" | "optional_parameter_declaration" => {
            n.child_by_field_name("declarator").and_then(|d| cpp_declared_name(d, src)).is_some_and(|d| d == name)
        }
        "template_declaration" => named_children(n).into_iter().skip(1).any(|c| cpp_introduces(c, name, src)),
        _ => false,
    }
}

/// The name a variable, field or parameter declarator declares: also a pointer or reference to a function
/// (`int (*cb)(int)`), never a function.
pub(super) fn cpp_declared_name(declarator: Node, src: &[u8]) -> Option<String> {
    let mut n = declarator;
    loop {
        match n.kind() {
            "identifier" | "field_identifier" => return Some(text(n, src).to_owned()),
            "function_declarator" => {
                let inner = n.child_by_field_name("declarator").filter(|d| d.kind() == "parenthesized_declarator")?;
                let inside = named_children(inner).into_iter().last()?;
                if !matches!(inside.kind(), "pointer_declarator" | "reference_declarator" | "pointer_type_declarator") {
                    return None;
                }
                n = inside;
            }
            "pointer_declarator" | "reference_declarator" | "array_declarator" | "init_declarator" | "parenthesized_declarator" | "attributed_declarator" => {
                n = n.child_by_field_name("declarator").or_else(|| named_children(n).into_iter().last())?;
            }
            _ => return None,
        }
    }
}

/// What a name written as a template argument is in the repository.
pub(crate) enum CppName {
    /// a class, by its qualified name
    Class(String),
    /// an alias of the type written
    Alias(String),
    /// an alias with several definitions (one per configuration)
    Aliases(Vec<String>),
    /// a parameter of the template around it
    Parameter,
    /// neither: a name from outside, a constant, an expression
    Unknown,
}

/// A template argument in a comparable form.
#[derive(PartialEq, Clone, Debug)]
enum CppArg {
    Class(String),
    /// a built-in type or a literal
    Plain(String),
    Std(String),
    Parameter(String),
    OneOf(Vec<(CppArg, String)>),
    Unknown(String),
}

/// The arguments of `a, b<c, d>` at the top level.
fn cpp_arguments(text: &str) -> Vec<String> {
    let (mut depth, mut out) = (0i32, vec![String::new()]);
    for c in text.chars() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        out.last_mut().unwrap().push(c);
    }
    out.into_iter().map(|a| a.trim().to_owned()).collect()
}

fn cpp_argument(text: &str, name: &dyn Fn(&str) -> CppName, depth: usize) -> (CppArg, String) {
    let squeezed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut base = squeezed.as_str();
    let mut suffix = String::new();
    // the pointers and references, and the `const` of what they reach (`const T*`, `T const&`)
    loop {
        let trimmed = base.trim_end();
        if let Some(rest) = trimmed.strip_suffix(['*', '&']) {
            suffix.insert(0, trimmed.chars().last().unwrap());
            base = rest;
        } else if let Some(rest) = trimmed.strip_suffix(" const") {
            suffix.insert_str(0, "c");
            base = rest;
        } else {
            base = trimmed;
            break;
        }
    }
    if let Some(rest) = base.strip_prefix("const ") {
        suffix.insert(0, 'c');
        base = rest.trim_start();
    }
    for word in ["struct ", "class ", "enum ", "typename "] {
        base = base.strip_prefix(word).unwrap_or(base).trim_start();
    }
    let words: Vec<&str> = base.split(' ').collect();
    const BUILTIN: [&str; 14] = ["unsigned", "signed", "short", "long", "int", "char", "double", "float", "bool", "void", "wchar_t", "char8_t", "char16_t", "char32_t"];
    if words.iter().all(|w| BUILTIN.contains(w)) {
        let has = |w: &str| words.contains(&w);
        let longs = words.iter().filter(|w| **w == "long").count();
        let plain = match words.iter().find(|w| matches!(**w, "char" | "double" | "float" | "bool" | "void" | "wchar_t" | "char8_t" | "char16_t" | "char32_t")) {
            Some(&"char") if has("unsigned") => "unsigned char".to_owned(),
            Some(&"char") if has("signed") => "signed char".to_owned(),
            Some(&"double") if longs > 0 => "long double".to_owned(),
            Some(one) => (*one).to_owned(),
            None => format!("{}{}", if has("unsigned") { "unsigned " } else { "" }, if has("short") { "short" } else { ["int", "long", "long long"][longs.min(2)] }),
        };
        return (CppArg::Plain(plain), suffix);
    }
    if matches!(base, "true" | "false") || base.chars().all(|c| c.is_ascii_digit()) && !base.is_empty() {
        return (CppArg::Plain(base.to_owned()), suffix);
    }
    let written = base.trim_start_matches("::");
    if written.starts_with("std::") {
        return (CppArg::Std(written.chars().filter(|c| !c.is_whitespace()).collect()), suffix);
    }
    if base.contains(['(', '+', '-', '/', '%', '=', '!', '"', '\'']) {
        if !base.contains('(') && matches!(name(base), CppName::Parameter) {
            return (CppArg::Parameter(base.to_owned()), suffix);
        }
        return (CppArg::Unknown(base.chars().filter(|c| !c.is_whitespace()).collect()), suffix);
    }
    match name(base) {
        // (the arguments of a class template are part of the type)
        CppName::Class(q) => (CppArg::Class(match base.split_once('<') {
            Some((_, args)) => format!("{q}<{}", args.chars().filter(|c| !c.is_whitespace()).collect::<String>()),
            None => q,
        }), suffix),
        CppName::Parameter => (CppArg::Parameter(base.to_owned()), suffix),
        CppName::Aliases(all) if depth < 6 => (CppArg::OneOf(all.iter().map(|t| cpp_argument(t, name, depth + 1)).map(|(a, inner)| (a, format!("{inner}{suffix}"))).collect()), String::new()),
        CppName::Alias(target) if depth < 6 => {
            let (found, inner) = cpp_argument(&target, name, depth + 1);
            (found, format!("{inner}{suffix}"))
        }
        _ => (CppArg::Unknown(written.chars().filter(|c| !c.is_whitespace()).collect()), suffix),
    }
}

/// The standard type a type of another library is written after (`absl::string_view`).
fn cpp_stands_for(written: &str) -> Option<&str> {
    let (_, leaf) = written.rsplit_once("::")?;
    matches!(leaf, "string" | "string_view" | "optional" | "variant" | "any" | "span" | "path" | "tuple" | "pair" | "vector" | "map" | "set" | "function").then_some(leaf)
}

/// Whether two arguments are one type or value; None when the source does not say.
fn cpp_same_argument(a: &(CppArg, String), b: &(CppArg, String)) -> Option<bool> {
    use CppArg::*;
    if a == b {
        return Some(true);
    }
    // (an integer type of the library, `std::uint32_t`, is one of the built-in ones)
    let integer = |s: &str| s.ends_with("_t") || s == "std::byte";
    // (a type of another library is no built-in one, unless its name says so)
    let library = |s: &str| s.contains("::") && !integer(s) && !s.contains('<');
    let is_type = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic()) && !matches!(s, "true" | "false");
    match (&a.0, &b.0) {
        (OneOf(all), _) => {
            return all.iter().map(|x| cpp_same_argument(x, b)).try_fold(false, |_, same| if same == Some(false) { Some(false) } else { None });
        }
        (_, OneOf(_)) => return cpp_same_argument(b, a),
        (Unknown(x), Plain(y)) | (Plain(y), Unknown(x)) if library(x) && is_type(y) => Some(false),
        // (`absl::string_view` stands for the standard type of that name, never for another one)
        (Unknown(x), Std(y)) | (Std(y), Unknown(x)) if cpp_stands_for(x).is_some_and(|leaf| {
            let other = strip_groups(y);
            let other = other.rsplit("::").next().unwrap_or("").to_owned();
            other != leaf && !other.starts_with("basic_")
        }) => Some(false),
        // (a pointer to a function is no class and no built-in type)
        (Unknown(x), Plain(_) | Std(_)) | (Plain(_) | Std(_), Unknown(x)) if x.contains("(*)(") || x.contains("(&)(") => Some(false),
        (Parameter(_), _) | (_, Parameter(_)) => Some(false),
        (Class(x), Class(y)) if x.split('<').next() != y.split('<').next() || !x.contains('<') && !y.contains('<') => Some(false),
        (Class(_), Class(_)) => None,
        (Plain(_), Plain(_)) | (Class(_), Plain(_)) | (Plain(_), Class(_)) => Some(false),
        (Std(x), Std(y)) => (!integer(x) && !integer(y)).then_some(false),
        (Std(x), Plain(_)) | (Plain(_), Std(x)) => (!integer(x)).then_some(false),
        (Std(_), Class(_)) | (Class(_), Std(_)) => Some(false),
        // a name from outside is no class of the repository; it may be an alias or a constant of anything else
        (Unknown(_), Class(_)) | (Class(_), Unknown(_)) => Some(false),
        (Unknown(_), _) | (_, Unknown(_)) => None,
    }
}

/// CPP-08, R2-CPP-05…07: which of the specializations `all` (arguments as written, own template parameters) the arguments
/// `written` select. None: none, the primary template is used; Some(None): the source does not say.
pub(crate) fn cpp_select(all: &[(String, Vec<String>)], written: &str, pattern_name: &dyn Fn(usize, &str) -> CppName, name: &dyn Fn(&str) -> CppName) -> Option<Option<usize>> {
    let given: Vec<String> = cpp_arguments(written);
    let forms: Vec<(CppArg, String)> = given.iter().map(|a| cpp_argument(a, name, 0)).collect();
    let flat = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let (mut full, mut partial, mut unknown): (Vec<usize>, Vec<usize>, bool) = (Vec::new(), Vec::new(), false);
    for (i, (pattern, parameters)) in all.iter().enumerate() {
        // (the template named inside its own specialization)
        if flat(pattern) == flat(written) && !parameters.is_empty() {
            return Some(Some(i));
        }
        let patterns = cpp_arguments(pattern);
        let mentions = |p: &str| p.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| parameters.iter().any(|x| x == w));
        let pack = pattern.contains("...");
        if patterns.len() != given.len() && !pack {
            // (default arguments: any of them may be this one)
            unknown |= patterns.len() > given.len();
            continue;
        }
        let mut fits = Some(true);
        for (k, p) in patterns.iter().enumerate() {
            let one = if mentions(p) {
                match given.get(k) {
                    Some(w) => {
                        let resolved = !matches!(forms[k].0, CppArg::Unknown(_)) || forms[k].1 != "";
                        // the form of an alias is the one of its target
                        let shown = match &forms[k] {
                            (CppArg::Class(t) | CppArg::Plain(t) | CppArg::Std(t) | CppArg::Parameter(t), suffix) => format!("{t}{}", suffix.replace('c', "")),
                            _ => w.clone(),
                        };
                        // (`Box<const T>`, `Box<T const>` take a constant type only)
                        let constant = |s: &str| s.contains("const");
                        if constant(p) && !p.contains('(') && !matches!(forms[k].0, CppArg::Unknown(_)) && !forms[k].1.contains('c') {
                            fits = Some(false);
                            break;
                        }
                        match cpp_specialization_matches(&[(p.replace("const ", "").replace(" const", ""), parameters.clone())], &shown) {
                            true => Some(true),
                            false if resolved || flat(p).contains('(') => Some(false),
                            false => None,
                        }
                    }
                    None => Some(true),
                }
            } else {
                match forms.get(k) {
                    Some(form) => cpp_same_argument(&cpp_argument(p, &|t| pattern_name(i, t), 0), form),
                    None => Some(true),
                }
            };
            match one {
                Some(true) => {}
                Some(false) => {
                    fits = Some(false);
                    break;
                }
                None => fits = None,
            }
        }
        match fits {
            Some(true) if parameters.is_empty() => full.push(i),
            Some(true) => partial.push(i),
            Some(false) => {}
            None => unknown = true,
        }
    }
    match (full.as_slice(), partial.as_slice(), unknown) {
        ([one], _, _) => Some(Some(*one)),
        ([], [], false) => None,
        ([], [one], false) => Some(Some(*one)),
        _ => Some(None),
    }
}

/// The pattern `all` (one argument as written, the template parameters) may be the argument `written`, by its form.
fn cpp_specialization_matches(all: &[(String, Vec<String>)], written: &str) -> bool {
    let flat = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let written = flat(written);
    all.iter().any(|(pattern, parameters)| {
        // the fixed pieces of the pattern around its parameters, in order
        let mut pieces: Vec<String> = vec![String::new()];
        let mut word = String::new();
        for c in pattern.replace("...", "").chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
                continue;
            }
            if parameters.contains(&word) {
                pieces.push(String::new());
            } else {
                pieces.last_mut().unwrap().push_str(&word);
            }
            word.clear();
            if !c.is_whitespace() {
                pieces.last_mut().unwrap().push(c);
            }
        }
        if pieces.len() == 1 {
            // (qualifiers aside, a namespace may be written or not)
            let leaf = |s: &str| s.split(',').map(|a| a.rsplit("::").next().unwrap_or(a).to_owned()).collect::<Vec<_>>();
            return leaf(&pieces[0]) == leaf(&written);
        }
        let (first, last) = (&pieces[0], &pieces[pieces.len() - 1]);
        if !written.starts_with(first.as_str()) || !written.ends_with(last.as_str()) || written.len() < first.len() + last.len() {
            return false;
        }
        let mut rest = &written[first.len()..written.len() - last.len()];
        pieces[1..pieces.len() - 1].iter().all(|p| match rest.find(p.as_str()) {
            Some(at) => {
                rest = &rest[at + p.len()..];
                true
            }
            None => false,
        })
    })
}

/// The member functions of the bases outside the repository that classes derive from most, by a word of the base's name.
pub(crate) fn foreign_member(base: &str, name: &str) -> bool {
    let base = cpp_scope(base);
    let leaf = base.rsplit("::").next().unwrap_or(&base);
    let list: &[&str] = match leaf {
        "streambuf" | "basic_streambuf" | "stringbuf" | "basic_stringbuf" | "filebuf" | "basic_filebuf" => &["pubimbue", "getloc", "pubsetbuf", "pubseekoff",
            "pubseekpos", "pubsync", "in_avail", "snextc", "sbumpc", "sgetc", "sgetn", "sputbackc", "sungetc", "sputc", "sputn", "eback", "gptr", "egptr", "gbump",
            "setg", "pbase", "pptr", "epptr", "pbump", "setp", "imbue", "setbuf", "seekoff", "seekpos", "sync", "showmanyc", "xsgetn", "underflow", "uflow",
            "pbackfail", "xsputn", "overflow", "str", "open", "close", "is_open"],
        "ostream" | "istream" | "iostream" | "ios" | "ofstream" | "ifstream" | "fstream" | "ostringstream" | "istringstream" | "stringstream"
        | "basic_ostream" | "basic_istream" => &["good", "eof", "fail", "bad", "rdstate", "setstate", "clear", "exceptions", "tie", "rdbuf", "copyfmt", "fill",
            "narrow", "widen", "flags", "setf", "unsetf", "precision", "width", "imbue", "getloc", "init", "put", "write", "tellp", "seekp", "flush", "get",
            "peek", "unget", "putback", "getline", "ignore", "read", "readsome", "gcount", "tellg", "seekg", "sync", "swap", "str", "open", "close", "is_open"],
        "vector" | "deque" | "list" | "string" | "basic_string" | "map" | "unordered_map" | "set" | "unordered_set" | "multimap" | "multiset" | "queue" | "stack"
        | "array" | "span" => &["assign", "at", "front", "back", "data", "begin", "end", "cbegin", "cend", "rbegin", "rend", "empty", "size", "max_size", "reserve",
            "capacity", "shrink_to_fit", "clear", "insert", "emplace", "erase", "push_back", "emplace_back", "pop_back", "push_front", "emplace_front",
            "pop_front", "resize", "swap", "append", "compare", "find", "substr", "count", "contains", "lower_bound", "upper_bound", "equal_range", "merge",
            "extract", "push", "pop", "top", "fill", "replace", "copy", "sort", "remove", "remove_if", "reverse", "unique", "splice", "c_str", "length", "first",
            "last", "subspan"],
        "thread" | "jthread" => &["join", "detach", "joinable", "get_id", "native_handle", "swap", "hardware_concurrency", "request_stop"],
        "mutex" | "recursive_mutex" | "shared_mutex" => &["lock", "unlock", "try_lock", "native_handle"],
        "enable_shared_from_this" => &["shared_from_this", "weak_from_this"],
        "exception" | "runtime_error" | "logic_error" | "invalid_argument" | "out_of_range" | "bad_alloc" | "system_error" => &["what", "code"],
        _ if leaf.starts_with('Q') && leaf[1..].starts_with(|c: char| c.is_ascii_uppercase()) => {
            let object = &["sender", "parent", "setParent", "children", "connect", "disconnect", "tr", "event", "eventFilter", "installEventFilter",
                "deleteLater", "objectName", "setObjectName", "property", "setProperty", "startTimer", "killTimer", "timerEvent", "childEvent", "customEvent",
                "findChild", "findChildren", "inherits", "metaObject", "blockSignals", "signalsBlocked", "thread", "moveToThread", "destroyed", "dumpObjectTree",
                "dynamicPropertyNames", "senderSignalIndex", "receivers", "isSignalConnected", "isWidgetType", "isWindowType"][..].contains(&name);
            if *object {
                return true;
            }
            let has = |words: &[&str]| words.iter().any(|w| leaf.contains(w));
            if has(&["Widget", "Window", "Dialog", "View", "Frame", "Button", "Label", "Edit", "Menu", "Bar", "Item"])
                && ["update", "show", "hide", "close", "resize", "move", "width", "height", "size", "rect", "geometry", "setGeometry", "layout", "setLayout", "font",
                    "setFont", "palette", "setPalette", "style", "setStyle", "window", "isVisible", "setVisible", "setEnabled", "isEnabled", "setFocus", "hasFocus",
                    "repaint", "raise", "lower", "grab", "adjustSize", "exec", "accept", "reject", "done", "open", "result", "polish", "componentComplete"].contains(&name)
            {
                return true;
            }
            if has(&["Thread", "Process", "Timer", "Application"]) && ["start", "stop", "run", "wait", "quit", "exit", "exec", "isRunning"].contains(&name) {
                return true;
            }
            if has(&["Model"]) && ["beginInsertRows", "endInsertRows", "beginRemoveRows", "endRemoveRows", "beginResetModel", "endResetModel", "createIndex", "index",
                "rowCount", "columnCount", "data", "setData", "headerData", "flags", "roleNames", "checkIndex", "persistentIndexList"].contains(&name)
            {
                return true;
            }
            if has(&["Device", "File", "Socket", "Buffer"]) {
                &["read", "write", "readAll", "readLine", "bytesAvailable", "setErrorString", "errorString", "isOpen", "open", "close", "size", "seek", "pos"]
            } else {
                return false;
            }
        }
        _ => return false,
    };
    list.contains(&name)
}

/// `int (*cb)(int)`, `int (&cb)(int) = f`: a pointer or reference to a function.
pub(super) fn cpp_function_pointer(declarator: Node) -> bool {
    let d = if declarator.kind() == "init_declarator" { declarator.child_by_field_name("declarator").unwrap_or(declarator) } else { declarator };
    d.kind() == "function_declarator" && d.child_by_field_name("declarator").is_some_and(|x| x.kind() == "parenthesized_declarator"
        && named_children(x).last().is_some_and(|i| matches!(i.kind(), "pointer_declarator" | "reference_declarator")))
}

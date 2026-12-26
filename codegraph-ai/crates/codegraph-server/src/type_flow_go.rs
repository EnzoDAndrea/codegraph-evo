// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the Go rules of the
//! common type-flow pass.
use super::*;

/// The deepest embedding level followed (as `go_bindings`).
const MAX_EMBEDDING: usize = 8;

/// `(c *Command)`, a single named result, is a `*Command`.
pub(super) fn one_result(written: String) -> String {
    let inner = written.trim().strip_prefix('(').and_then(|r| r.strip_suffix(')'));
    match inner {
        Some(inner) if split_top(inner, ',').len() == 1 => go_result_type(inner).to_owned(),
        _ => written,
    }
}

/// The type of one of several results; `(a, b *T, err error)` writes it after the last name of its group.
pub(super) fn result_at(results: &[String], at: usize) -> Option<&str> {
    let named = results.iter().any(|r| go_result_type(r) != r.trim());
    let written = if named { results.get(at..)?.iter().find(|r| go_result_type(r) != r.trim())? } else { results.get(at)? };
    Some(go_result_type(written))
}

/// What a function type returns: `func(a, b T) (T, error)` → `(T, error)`.
pub(super) fn function_result(written: &str) -> Option<String> {
    let parameters = written.trim().strip_prefix("func")?.trim_start();
    let mut depth = 0i32;
    for (i, c) in parameters.char_indices() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        if depth == 0 {
            let result = parameters[i + c.len_utf8()..].trim();
            return (!result.is_empty()).then(|| one_result(result.to_owned()));
        }
    }
    None
}

/// The fields written in the body of an anonymous struct: the type of `member`.
pub(super) fn anonymous_field(body: &str, member: &str) -> Option<String> {
    let written: Vec<String> = body.split(['\n', ';']).filter_map(|line| {
        let line = line.split("//").next()?.split('`').next()?.trim();
        // `a, b T`: the names, then the type; an embedded field (`*Command`) has no name
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let mut names = Vec::new();
        let mut k = 0;
        while k < tokens.len() {
            names.push(tokens[k].trim_end_matches(','));
            k += 1;
            if !tokens[k - 1].ends_with(',') {
                break;
            }
        }
        let ty = tokens.get(k..)?.join(" ");
        (!ty.is_empty() && names.contains(&member)).then_some(ty)
    }).collect();
    let [one] = &written[..] else { return None };
    Some(one.clone())
}

impl Facts {
    pub(super) fn go_same_package(&self, one: &str, other: &str) -> bool {
        parent_directory(one) == parent_directory(other) && self.go_packages.get(one) == self.go_packages.get(other)
    }

    /// What the file `declared` declares at package level is seen, without a qualifier, in the file `from`.
    pub(super) fn go_visible(&self, declared: &str, from: &str) -> bool {
        self.go_same_package(declared, from) && (!declared.ends_with("_test.go") || from.ends_with("_test.go"))
    }
}

/// What a selector finds through the embedded fields.
enum Promoted {
    Method(MethodFact),
    Field(Option<Ty>),
}

impl<'a> Eval<'a> {
    /// A defined type (`type List []*T`, `type Tree[T any] map[string]T`) as its underlying type; any other type as it is.
    pub(super) fn go_underlying(&self, ty: Ty) -> Ty {
        let mut ty = ty;
        for _ in 0..4 {
            if self.ctx.family != Family::Go || !ty.wraps.is_empty() {
                break;
            }
            let Some((written, path)) = ty.node.and_then(|n| self.facts.go_underlying.get(&n)) else { break };
            let at = (path.clone(), String::new());
            let Some(text) = self.go_instance(written, &ty) else { break };
            // (a type defined by another named one goes on with it)
            let Some(next) = self.typed_text(&text, &at) else { break };
            ty = next;
        }
        ty
    }

    /// The one function among the definitions of a name in a package, or the first of those written for several builds when they
    /// return the same.
    pub(super) fn go_one_of<'m>(&self, all: &[&'m MethodFact]) -> Option<&'m MethodFact> {
        if let [one] = all {
            return Some(one);
        }
        let reachable = self.facts.go_builds.reachable(&all.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), &self.ctx.path);
        let first = reachable.iter().map(|i| all[*i]).min_by(|a, b| a.path.cmp(&b.path))?;
        reachable.iter().all(|i| all[*i].return_type == first.return_type).then_some(first)
    }

    /// A type declared in the function around the call (`type task struct { idx *Index }`) has no methods: it is its underlying
    /// type.
    pub(super) fn go_local_definition(&self, ty: &Ty, at: &Place) -> Option<Ty> {
        if self.ctx.family != Family::Go || at.0 != self.ctx.path || ty.qualifier.contains('.') || !ty.args.is_empty() || !ty.wraps.is_empty() {
            return None;
        }
        let constraint = self.go_local_type(&ty.name)??;
        let written = parse_type(constraint.strip_prefix('#')?)?;
        structural(&written).then(|| Ty { at: Some(at.clone()), ..written })
    }

    /// The underlying type written after the type parameters (`[T any] []T`), with the arguments of `ty` in their place.
    fn go_instance(&self, written: &str, ty: &Ty) -> Option<String> {
        let written = written.trim();
        let Some(list) = written.strip_prefix('[') else { return Some(written.to_owned()) };
        let (mut depth, mut close) = (1i32, None);
        for (i, c) in list.char_indices() {
            depth += i32::from(c == '[') - i32::from(c == ']');
            if depth == 0 {
                close = Some(i);
                break;
            }
        }
        let (parameters, rest) = (&list[..close?], list[close? + 1..].trim());
        // (`[]T`, `[4]T`, `[size]T`: an array or a slice)
        if !parameters.trim().contains(char::is_whitespace) {
            return Some(written.to_owned());
        }
        let names: Vec<&str> = split_top_str(parameters).into_iter().map(|p| p.split_whitespace().next().unwrap_or("")).collect();
        if names.len() != ty.args.len() {
            return None;
        }
        let at = ty.at.clone().unwrap_or_else(|| self.here());
        let arguments: Vec<String> = ty.args.iter().map(|a| self.typed_text(a, &at).and_then(|t| self.portable(&t)).unwrap_or_else(|| a.clone())).collect();
        let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        Some(replace_words(rest, &names, &arguments))
    }

    /// What a method of an instance of a generic type returns (`func (s *Set[X]) All() []X` of a `Set[E]`).
    pub(super) fn go_instance_result(&self, m: &MethodFact, ty: &Ty) -> Option<Ty> {
        let (line, written) = (m.line?, m.return_type.as_deref()?);
        let parameters = self.with_parsed(&m.path, |root, src| {
            let node = named_children(root).into_iter().find(|n| n.kind() == "method_declaration" && n.start_position().row + 1 == line)?;
            let mut of = named_children(node.child_by_field_name("receiver")?).into_iter().next()?.child_by_field_name("type")?;
            while of.kind() != "generic_type" {
                of = named_children(of).into_iter().next()?;
            }
            Some(named_children(of.child_by_field_name("type_arguments")?).into_iter().map(|a| text(a, src).to_owned()).collect::<Vec<_>>())
        })?;
        (parameters.len() == ty.args.len() && mentions(written, &parameters)).then(|| self.typed_text(&self.with_arguments(written, &parameters, ty), &m.place())).flatten()
    }

    /// What a function called with explicit type arguments returns: `New[string]()`, `lib.New[string](x)`.
    pub(super) fn go_instantiated(&self, call: Node) -> Option<Ty> {
        let (base, arguments) = match call.kind() {
            "type_conversion_expression" => {
                let generic = call.child_by_field_name("type").filter(|t| t.kind() == "generic_type")?;
                (generic.child_by_field_name("type")?, generic.child_by_field_name("type_arguments").map(named_children)?)
            }
            "call_expression" => match call.child_by_field_name("type_arguments") {
                Some(list) => (call.child_by_field_name("function")?, named_children(list)),
                None => {
                    let index = call.child_by_field_name("function").filter(|f| f.kind() == "index_expression")?;
                    (index.child_by_field_name("operand")?, vec![index.child_by_field_name("index")?])
                }
            },
            _ => return None,
        };
        let written = text(base, self.src);
        let (package, name) = written.split_once('.').map_or((None, written), |(p, n)| (Some(p), n));
        if !matches!(self.find_decl(package.unwrap_or(name), call), Lookup::Missing) {
            return None;
        }
        let function = match package {
            None => self.free_function(name, None)?,
            Some(package) => {
                let directory = self.facts.go_imports.get(&self.ctx.path)?.get(package)?.clone()?;
                let all: Vec<&MethodFact> = self.facts.functions.get(&(Family::Go, name.to_owned()))?.iter()
                    .filter(|m| parent_directory(&m.path) == directory && !m.path.ends_with("_test.go")).collect();
                self.go_one_of(&all)?.clone()
            }
        };
        let line = function.line?;
        let parameters = self.with_parsed(&function.path, |root, src| {
            let node = named_children(root).into_iter().find(|n| n.kind() == "function_declaration" && n.start_position().row + 1 == line)?;
            let mut out: Vec<String> = Vec::new();
            for p in named_children(node.child_by_field_name("type_parameters")?) {
                let mut cursor = p.walk();
                out.extend(p.children_by_field_name("name", &mut cursor).map(|n| text(n, src).to_owned()));
            }
            Some(out)
        })?;
        if arguments.len() > parameters.len() {
            return None;
        }
        let here = self.here();
        let given: Vec<String> = arguments.iter().map(|a| text(*a, self.src)).map(|a| self.typed_text(a, &here).and_then(|t| self.portable(&t)).unwrap_or_else(|| a.to_owned())).collect();
        self.typed_text(&replace_words(function.return_type.as_deref()?, &parameters[..given.len()], &given), &function.place())
    }

    /// The type a conversion with a written type gives: `List[T](x)`, `[]T(x)`, `(*T)(x)`.
    pub(super) fn go_conversion(&self, expr: Node) -> Option<String> {
        match expr.kind() {
            "type_conversion_expression" => {
                let mut written = text(expr.child_by_field_name("type")?, self.src).trim();
                while let Some(inner) = written.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
                    written = inner.trim();
                }
                // (`handlers[i](x)` calls an element of a variable)
                let base: String = written.trim_start_matches('*').chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                (base.is_empty() || matches!(self.find_decl(&base, expr), Lookup::Missing)).then(|| written.to_owned())
            }
            "call_expression" => {
                let function = expr.child_by_field_name("function").filter(|f| f.kind() == "parenthesized_expression")?;
                let written = text(function, self.src).trim_start_matches('(').trim_end_matches(')').trim();
                let named = written.strip_prefix('*')?.trim();
                if !named.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '[' | ']' | ',' | ' ' | '*')) {
                    return None;
                }
                // (`(*f)(x)` calls through the pointer `f`)
                let first = named.split(['.', '[']).next().unwrap_or(named);
                matches!(self.find_decl(first, expr), Lookup::Missing).then(|| named.to_owned())
            }
            _ => None,
        }
    }

    /// The function type written for a value that is called: a parameter or variable (`f func() T`), a field (`tc.setup`), an
    /// element (`table[k]`), or a value of a type defined as one (`type Handler func() T`).
    pub(super) fn go_function_type(&self, value: Node, depth: usize) -> Option<(String, Place)> {
        let (written, at) = match value.kind() {
            "parenthesized_expression" => return self.go_function_type(named_children(value).into_iter().next()?, depth),
            // (`(*f)(x)` with `f *func(…)`)
            "unary_expression" if text(value, self.src).starts_with('*') => {
                match value.child_by_field_name("operand").filter(|o| o.kind() == "identifier").map(|o| self.find_decl(text(o, self.src), o)) {
                    Some(Lookup::Found(Decl { ty: Some(ty), .. })) => (ty.trim().strip_prefix('*')?.to_owned(), self.here()),
                    _ => return None,
                }
            }
            "identifier" => match self.find_decl(text(value, self.src), value) {
                Lookup::Found(Decl { ty: Some(ty), .. }) => (ty, self.here()),
                Lookup::Typed(ty) => return self.go_defined_function(&ty),
                _ => return None,
            },
            "selector_expression" => {
                let object = value.child_by_field_name("operand")?;
                if self.go_package(object).is_some() {
                    return None;
                }
                let member = text(value.child_by_field_name("field")?, self.src);
                let ty = self.type_of(object, depth).filter(|t| t.wraps.is_empty() && !t.is_static)?;
                if ty.name == GO_STRUCT {
                    (anonymous_field(&ty.args[0], member)?, ty.at.clone().unwrap_or_else(|| self.here()))
                } else {
                    let t = self.resolve_type(&ty)?;
                    let (_, written, _) = self.class_fields(&t).into_iter().find(|(n, _, _)| n == member)?;
                    (written?, t.place())
                }
            }
            "index_expression" => {
                let base = self.go_underlying(self.type_of(value.child_by_field_name("operand")?, depth)?);
                let (_, element) = element_texts(&base)?;
                (element, base.at.clone().unwrap_or_else(|| self.here()))
            }
            _ => return None,
        };
        if written.trim().starts_with("func") {
            return Some((written, at));
        }
        self.go_defined_function(&self.typed_text(&written, &at)?)
    }

    fn go_defined_function(&self, ty: &Ty) -> Option<(String, Place)> {
        let (written, path) = self.facts.go_underlying.get(&ty.node?)?;
        let text = self.go_instance(written, ty)?;
        text.trim_start().starts_with("func").then(|| (text, (path.clone(), String::new())))
    }

    /// The method `name` of a struct or defined type: its own, else the promoted one (a field of that name hides it).
    pub(super) fn go_method(&self, t: &TypeFact, name: &str) -> Option<MethodFact> {
        let mut own = self.own_methods(t, name, None, false);
        match own.len() {
            1 => return own.pop(),
            0 => {}
            _ => {
                let reachable = self.facts.go_builds.reachable(&own.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), &self.ctx.path);
                if let [one] = reachable[..] {
                    return Some(own.swap_remove(one));
                }
                if !reachable.is_empty() {
                    self.memo.borrow_mut().alternatives = Some((name.to_owned(), reachable.into_iter().map(|i| own[i].id).collect()));
                }
                return None;
            }
        }
        if self.class_fields(t).iter().any(|(n, _, _)| n == name) {
            return None;
        }
        match self.go_promoted(t, name)? {
            Promoted::Method(m) => Some(m),
            Promoted::Field(_) => None,
        }
    }

    pub(super) fn go_promoted_field(&self, t: &TypeFact, name: &str) -> Option<Ty> {
        // (`type A B`: the fields of the struct `B` are those of `A`)
        if let Some((written, path)) = self.facts.go_underlying.get(&t.id) {
            let of = self.typed_text(written, &(path.clone(), String::new())).filter(|o| o.node.is_some_and(|n| n != t.id))?;
            let depth = self.memo.borrow().alias_depth;
            if depth >= MAX_EMBEDDING {
                return None;
            }
            self.memo.borrow_mut().alias_depth = depth + 1;
            let out = self.resolve_type(&of).and_then(|t| self.field_type(&t, name, 0));
            self.memo.borrow_mut().alias_depth = depth;
            return out;
        }
        match self.go_promoted(t, name)? {
            Promoted::Field(ty) => ty,
            Promoted::Method(_) => None,
        }
    }

    /// The written types a struct embeds.
    fn go_embeds(&self, t: &TypeFact) -> Vec<String> {
        self.with_parsed(&t.path, |root, src| {
            let list = class_at(Family::Go, root, src, t)?.child_by_field_name("type")
                .and_then(|ty| named_children(ty).into_iter().find(|c| c.kind() == "field_declaration_list"))?;
            Some(named_children(list).into_iter().filter(|m| m.kind() == "field_declaration" && m.child_by_field_name("name").is_none())
                .filter_map(|m| m.child_by_field_name("type")).map(|ty| text(ty, src).to_owned()).collect())
        }).unwrap_or_default()
    }

    /// The Go selector rule: the one method or field of that name at the shallowest depth. An embedded type that is not known
    /// may have the name at the depths below it: nothing is found past it (at its own depth two of them are no program).
    fn go_promoted(&self, root: &TypeFact, member: &str) -> Option<Promoted> {
        let mut seen: HashSet<NodeId> = HashSet::from([root.id]);
        let mut level: Vec<TypeFact> = vec![root.clone()];
        for _ in 0..MAX_EMBEDDING {
            let (mut inner, mut unknown) = (Vec::new(), false);
            for holder in &level {
                let at = holder.place();
                for written in self.go_embeds(holder) {
                    match self.typed_text(&written, &at).filter(|t| t.wraps.is_empty() && t.node.is_some()).and_then(|t| self.resolve_type(&t)) {
                        Some(t) => inner.push(t),
                        None => unknown = true,
                    }
                }
            }
            inner.retain(|t| !seen.contains(&t.id));
            if inner.is_empty() && !unknown {
                return None;
            }
            let mut found: Vec<Promoted> = Vec::new();
            for t in &inner {
                seen.insert(t.id);
                if t.is_interface {
                    unknown |= !self.go_interface_known(t, 0);
                    found.extend(self.lookup(t, member, None, false).map(Promoted::Method));
                    continue;
                }
                found.extend(self.own_methods(t, member, None, false).into_iter().map(Promoted::Method));
                if let Some((_, ty, _)) = self.class_fields(t).into_iter().find(|(n, _, _)| n == member) {
                    let at = t.place();
                    found.push(Promoted::Field(ty.and_then(|ty| self.typed_text(&ty, &at))));
                }
            }
            if unknown && found.is_empty() || found.len() > 1 {
                return None;
            }
            if let Some(one) = found.pop() {
                return Some(one);
            }
            level = inner;
        }
        None
    }

    /// Every interface an interface embeds is one of the repository: its methods are all known.
    fn go_interface_known(&self, t: &TypeFact, depth: usize) -> bool {
        depth < MAX_EMBEDDING && self.facts.go_embedded.get(&t.id).into_iter().flatten().all(|written| {
            parse_type(written).and_then(|w| self.resolve_type_in(&w, &t.place()))
                .is_some_and(|inner| inner.id == t.id || inner.is_interface && self.go_interface_known(&inner, depth + 1))
        })
    }
}

/// `text` split at its top-level commas.
fn split_top_str(text: &str) -> Vec<&str> {
    let (mut depth, mut from, mut out) = (0i32, 0usize, Vec::new());
    for (i, c) in text.char_indices() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(text[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(text[from..].trim());
    out
}

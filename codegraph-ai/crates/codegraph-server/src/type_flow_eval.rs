// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the evaluation of a receiver and the decision of a site of the common type-flow pass.
use super::*;

impl<'a> Eval<'a> {
    /// The unique repository type a name stands for, from the caller's point of view.
    /// A type name written in the caller's file.
    pub(super) fn resolve_type(&self, ty: &Ty) -> Option<TypeFact> {
        self.resolve_type_in(ty, &self.here())
    }

    pub(super) fn resolve_type_in(&self, ty: &Ty, at: &Place) -> Option<TypeFact> {
        self.resolve_type_at(ty, &at.0, &at.1)
    }

    /// A type name resolved where it is written (`path`, `crate_root`): a return or field type is read in the
    /// declaring file, never in the caller's.
    pub(super) fn resolve_type_at(&self, ty: &Ty, path: &str, crate_root: &str) -> Option<TypeFact> {
        if let Some(id) = ty.node {
            let (f, name) = self.facts.type_of_id.get(&id)?;
            return self.facts.types.get(&(*f, name.clone()))?.iter().find(|t| t.id == id).cloned();
        }
        let (crate_root, scope) = place_scope(crate_root);
        if self.ctx.family == Family::Rust && !ty.is_self {
            if let Some(found) = self.rust_declared(ty, path, scope) {
                return found;
            }
        }
        if self.ctx.family == Family::Cpp {
            // (two aliases of each other, in different configurations or programs of the repository, name no type)
            let mut seen: HashSet<(String, String)> = HashSet::new();
            let mut last: Option<Ty> = None;
            while let Some(expanded) = self.cpp_expand(last.as_ref().unwrap_or(ty)) {
                if !seen.insert((expanded.qualifier.clone(), expanded.name.clone())) {
                    return None;
                }
                last = Some(expanded);
            }
            if let Some(expanded) = last {
                return self.resolve_type_expanded(&expanded, path, crate_root);
            }
        }
        self.resolve_type_expanded(ty, path, crate_root)
    }

    /// [`Self::resolve_type_at`] of a type whose C++ aliases are expanded.
    fn resolve_type_expanded(&self, ty: &Ty, path: &str, crate_root: &str) -> Option<TypeFact> {
        if self.ctx.family == Family::Cpp {
            // an unqualified name the caller's file declares as an alias at namespace scope is
            // that alias (of a foreign type when not expanded above), never a class of another file
            if !ty.qualifier.contains("::") && self.facts.cpp_aliases.get(&ty.name)
                .is_some_and(|all| all.iter().any(|(outer, _, p)| outer.is_none() && *p == self.ctx.path))
                && !self.facts.types.get(&(Family::Cpp, ty.name.clone())).is_some_and(|all| all.iter().any(|t| t.path == self.ctx.path))
            {
                return None;
            }
        }
        // GO-02, GO-03: a type or type parameter the function around the call declares hides the package's
        if self.ctx.family == Family::Go && path == self.ctx.path && !ty.qualifier.contains('.') {
            if let Some(constraint) = self.go_local_type(&ty.name) {
                if let Some(target) = constraint.as_deref().and_then(|c| c.strip_prefix('=')) {
                    // (an alias of the function; one of itself names the package's type)
                    let target = parse_type(target)?;
                    if target.name == ty.name && target.qualifier == ty.qualifier {
                        return None;
                    }
                    return self.resolve_type_at(&target, path, crate_root);
                }
                if constraint.as_deref().is_some_and(|c| c.starts_with('#')) {
                    return None;
                }
                // the methods of `v T` with `T lib.Shape` are the interface's
                let constraint = constraint.and_then(|c| parse_type(&c)).filter(|c| c.name != ty.name)?;
                return self.resolve_type_at(&constraint, path, crate_root).filter(|t| t.is_interface);
            }
        }
        if self.ctx.family == Family::Go {
            if let Some((target, file)) = self.go_alias(ty, path) {
                // (an alias of an alias: a few steps, a cycle is no program)
                let depth = self.memo.borrow().alias_depth;
                if depth >= 8 {
                    return None;
                }
                self.memo.borrow_mut().alias_depth = depth + 1;
                let out = self.resolve_type_at(&target, &file, crate_root);
                self.memo.borrow_mut().alias_depth = depth;
                return out;
            }
        }
        // CPP-08: a class template with specializations and no primary body (`MockFunction<R(Args...)>`)
        if self.ctx.family == Family::Cpp && !ty.args.is_empty() && !self.facts.types.contains_key(&(Family::Cpp, ty.name.clone())) {
            return self.cpp_specialization(&ty.name, &ty.args.join(","), &[])?.filter(|t| self.cpp_visible(t, ty, path));
        }
        let declared = self.facts.types.get(&(self.ctx.family, ty.name.clone()))?;
        // a name the file imports from a crate that is not the repository's (`use
        // tree_sitter::Node;`) is never a repository type; one imported from a repository crate is that crate's
        let rust: Vec<TypeFact>;
        let declared: &Vec<TypeFact> = match self.rust_file_use_head(ty, path) {
            // a module the file declares (`mod model;` + `use model::X;`) or a type in scope (`use Kind::*`) is local
            Some(head) if !self.facts.types.contains_key(&(Family::Rust, head.clone())) => {
                // a crate without a readable manifest has no known name: kept
                rust = declared.iter().filter(|t| rust_manifest_name(&t.crate_root).is_none_or(|c| c == head)).cloned().collect();
                if rust.is_empty() {
                    return None;
                }
                &rust
            }
            _ => declared,
        };
        // R2-RS-01: a type written with a path (`io::Error`, `imp::Entry`) is the one its path leads to, never a homonym
        let qualified: Vec<TypeFact>;
        let declared: &Vec<TypeFact> = if self.ctx.family == Family::Rust && !ty.is_self && ty.qualifier.contains("::") {
            qualified = self.rust_qualified(ty, path, crate_root, declared);
            if qualified.is_empty() {
                return None;
            }
            &qualified
        } else { declared };
        // RS-05: an unqualified name of a type of another file is imported, by its name or by a glob of a module of the
        // repository
        if self.ctx.family == Family::Rust && !ty.qualifier.contains("::") && !ty.is_self && !self.rust_name_seen(&ty.name, path) {
            let here: Vec<&TypeFact> = declared.iter().filter(|t| t.path == path).collect();
            let [one] = here[..] else { return None };
            return Some(one.clone());
        }
        // a Go type is named through its package: `lib.T` in the directory `lib` is imported
        // from, `T` in the file's own directory
        let mut go: Vec<TypeFact>;
        let declared: &Vec<TypeFact> = if let (Family::Go, Some(imports)) = (self.ctx.family, self.facts.go_imports.get(path)) {
            let directory = match ty.qualifier.split_once('.') {
                Some((package, _)) => match imports.get(package.trim()) {
                    Some(Some(directory)) => Some(directory.clone()),
                    Some(None) => return None,
                    None => None,
                },
                None if imports.contains_key(".") => None,
                None => Some(parent_directory(path)),
            };
            if let Some(directory) = directory {
                let own = !ty.qualifier.contains('.');
                go = declared.iter().filter(|t| parent_directory(&t.path) == directory
                    && if own { self.facts.go_visible(&t.path, path) } else { !t.path.ends_with("_test.go") }).cloned().collect();
                if go.is_empty() {
                    return None;
                }
                // a type declared once per build (its methods are looked up in all of them)
                if go.len() > 1 {
                    let reachable = self.facts.go_builds.reachable(&go.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(), &self.ctx.path);
                    if let Some(first) = reachable.into_iter().min_by(|a, b| go[*a].path.cmp(&go[*b].path)) {
                        return Some(go.swap_remove(first));
                    }
                }
                &go
            } else { declared }
        } else { declared };
        // a class defined in another source file (not a header) belongs to another translation unit
        let tu: Vec<TypeFact>;
        let declared: &Vec<TypeFact> = if self.ctx.family == Family::Cpp {
            let visible: Vec<TypeFact> = declared.iter().filter(|t| t.path == path || t.path == self.ctx.path || !cpp_source_file(&t.path)).cloned().collect();
            // a header no file includes (`port_example.h`, documentation) is no part of a program, among homonyms
            let included: Vec<TypeFact> = visible.iter().filter(|t| self.cpp_reachable(&t.path)).cloned().collect();
            tu = if included.is_empty() { visible } else { included }.into_iter().filter(|t| self.cpp_visible(t, ty, path)).collect();
            if tu.is_empty() {
                return None;
            }
            // (homonyms: the one left is visible from the call's own namespace, not only from another of the file)
            if let ([one], true) = (&tu[..], declared.len() > 1 && path == self.ctx.path && !ty.qualifier.contains("::")) {
                if one.path != path && one.enclosing.is_none() && !self.cpp_visible_from_call(one) {
                    return None;
                }
            }
            &tu
        } else { declared };
        // C++: a nested class is named by its simple name only inside its enclosing class (or through a qualifier)
        let visible: Vec<TypeFact> = declared.iter().filter(|t| match &t.enclosing {
            None => true,
            Some(outer) => self.owner.as_deref() == Some(outer.as_str()) || ty.qualifier.contains(&format!("{outer}::")),
        }).cloned().collect();
        let all: &Vec<TypeFact> = if visible.is_empty() { declared } else { &visible };
        // CPP-08: the arguments may select a specialization of the class template, a class of its own
        if self.ctx.family == Family::Cpp && !ty.args.is_empty() {
            if let Some(one) = self.cpp_specialization(&ty.name, &ty.args.join(","), all) {
                return one;
            }
        }
        // inside a class its nested class hides homonyms of the namespaces (`DBImpl::Writer`
        // against `log::Writer`)
        let nested: Vec<TypeFact>;
        let all: &Vec<TypeFact> = if self.ctx.family == Family::Cpp && !ty.qualifier.contains("::") {
            nested = all.iter().filter(|t| t.enclosing.is_some() && t.enclosing.as_deref() == self.owner.as_deref()).cloned().collect();
            if nested.is_empty() || nested.len() == all.len() { all } else { &nested }
        } else { all };
        // a written C++ scope (`a::B::T`) must end the qualified name of the type
        let written = cpp_scope(&ty.qualifier);
        let scoped: Vec<TypeFact>;
        let all: &Vec<TypeFact> = if self.ctx.family == Family::Cpp && written.contains("::") {
            scoped = all.iter().filter(|t| {
                let q = cpp_scope(&t.qualified);
                q == written || q.ends_with(&format!("::{written}"))
            }).cloned().collect();
            if scoped.is_empty() {
                return None;
            }
            &scoped
        } else { all };
        let pick = |list: Vec<&TypeFact>| -> Option<TypeFact> { (list.len() == 1).then(|| list[0].clone()) };
        if all.len() == 1 {
            return Some(all[0].clone());
        }
        // among homonyms, the type of the module a `use` of the file imports the name from
        if self.ctx.family == Family::Rust && !ty.qualifier.contains("::") {
            if let Some(module) = self.rust_use_module(&ty.name, path) {
                let imported = all.iter().filter(|t| t.crate_root == crate_root
                    && (t.path.ends_with(&format!("/{module}.rs")) || t.path.ends_with(&format!("/{module}/mod.rs")))).collect();
                if let Some(t) = pick(imported) {
                    return Some(t);
                }
            }
        }
        if !ty.qualifier.is_empty() && ty.qualifier.contains([':', '.']) {
            let q = ty.qualifier.replace(' ', "");
            let tail = q.trim_start_matches("crate::").trim_start_matches("self::").trim_start_matches("super::");
            let by_qualifier: Vec<&TypeFact> = all.iter().filter(|t| t.qualified.ends_with(tail)).collect();
            if let Some(t) = pick(by_qualifier) {
                return Some(t);
            }
            // `krate::T` / `krate::m::T` names the single `T` of the repository crate `krate`
            if self.ctx.family == Family::Rust && q.contains("::") {
                let head = q.split("::").next().unwrap_or("");
                if !matches!(head, "crate" | "self" | "super" | "") {
                    let in_crate: Vec<&TypeFact> = all.iter().filter(|t| rust_manifest_name(&t.crate_root).as_deref() == Some(head)).collect();
                    if !in_crate.is_empty() {
                        return pick(in_crate);
                    }
                }
            }
        }
        // an unqualified C++ name written in the caller's file is looked up from the caller's
        // scope outwards; the innermost non-global scope declaring it wins when no homonym is nested inside it
        if self.ctx.family == Family::Cpp && path == self.ctx.path && !ty.qualifier.contains("::") {
            if let Some(t) = self.cpp_scope_lookup(all) {
                return Some(t);
            }
        }
        let same_file: Vec<&TypeFact> = all.iter().filter(|t| t.path == path).collect();
        if same_file.len() > 1 && path == self.ctx.path {
            // homonym local classes (one `struct State` per function): the one around the call
            let around: Vec<&TypeFact> = same_file.iter().copied().filter(|t| t.line_start <= self.line && self.line <= t.line_end).collect();
            if around.len() == 1 {
                return Some(around[0].clone());
            }
        }
        if !same_file.is_empty() {
            return pick(same_file);
        }
        if !crate_root.is_empty() {
            let same_crate: Vec<&TypeFact> = all.iter().filter(|t| t.crate_root == crate_root).collect();
            if !same_crate.is_empty() {
                return pick(same_crate);
            }
        }
        None
    }

    /// Methods named `name` that the type itself declares (definitions first, else a single virtual declaration).
    pub(super) fn own_methods(&self, t: &TypeFact, name: &str, arity: Option<usize>, _statics: bool) -> Vec<MethodFact> {
        let Some(list) = self.facts.methods.get(&(self.ctx.family, t.name.clone())) else { return Vec::new() };
        // a shared simple name is only trusted within the declaring crate (Rust) or when the type name is unique
        let shared = self.facts.types.get(&(self.ctx.family, t.name.clone())).is_some_and(|all| all.len() > 1);
        let named: Vec<&MethodFact> = list.iter().filter(|m| m.name == name && !m.is_deleted).collect();
        // CPP-08
        if self.ctx.family == Family::Cpp && self.facts.cpp_specialized.contains_key(&t.name) {
            let mine = self.cpp_of_specialization(t, named.into_iter().cloned().collect());
            return self.narrow_members(mine, arity, t);
        }
        // the members of a class defined in a source file are in that file
        if self.ctx.family == Family::Cpp && cpp_source_file(&t.path) {
            let mine: Vec<MethodFact> = named.into_iter().filter(|m| m.path == t.path).cloned().collect();
            return self.narrow_members(mine, arity, t);
        }
        // C++: the qualified scope of each method names its class exactly
        if shared && self.ctx.family == Family::Cpp && !named.is_empty() && named.iter().all(|m| m.scope.is_some()) {
            let scope = cpp_scope(&t.qualified);
            let mine: Vec<MethodFact> = named.iter().filter(|m| m.scope.as_deref() == Some(scope.as_str())).map(|m| (*m).clone()).collect();
            return self.narrow_members(mine, arity, t);
        }
        // the methods of a Go type are declared in its own package
        if shared && self.ctx.family == Family::Go {
            let mine: Vec<MethodFact> = named.into_iter().filter(|m| self.facts.go_same_package(&m.path, &t.path)).cloned().collect();
            return self.narrow_members(mine, arity, t);
        }
        // a Rust type alone with its name in its file owns the methods `impl`ed in that file;
        // homonym types of the same crate in other files do not compete for them
        if shared && self.ctx.family == Family::Rust && !t.path.is_empty() {
            let here = self.facts.types.get(&(Family::Rust, t.name.clone())).map_or(0, |l| l.iter().filter(|x| x.path == t.path).count());
            let local: Vec<MethodFact> = named.iter().filter(|m| m.path == t.path).map(|m| (*m).clone()).collect();
            if here == 1 && !local.is_empty() {
                return self.narrow_members(local, arity, t);
            }
        }
        // without a crate to tell homonym types apart, a homonym method in another file makes the owner unprovable
        if shared && t.crate_root.is_empty() && named.iter().any(|m| m.path != t.path) {
            return Vec::new();
        }
        let mine: Vec<&MethodFact> = named.into_iter()
            .filter(|m| !shared || (!t.crate_root.is_empty() && m.crate_root == t.crate_root) || m.path == t.path)
            .collect();
        self.narrow_members(mine.into_iter().cloned().collect(), arity, t)
    }

    /// Definitions first (by arity among overloads), else a virtual/abstract declaration without any definition,
    /// which is the static target itself.
    pub(super) fn narrow_members(&self, mine: Vec<MethodFact>, arity: Option<usize>, t: &TypeFact) -> Vec<MethodFact> {
        let narrowed = |list: Vec<MethodFact>| -> Vec<MethodFact> {
            if list.len() > 1 && self.syntax.overloads {
                if let Some(n) = arity {
                    let fit: Vec<MethodFact> = list.iter().filter(|m| arity_fits(m, n)).cloned().collect();
                    if !fit.is_empty() {
                        return fit;
                    }
                }
            }
            list
        };
        let definitions: Vec<MethodFact> = mine.iter().filter(|m| !m.is_signature).cloned().collect();
        if !definitions.is_empty() {
            return narrowed(definitions);
        }
        let virtuals: Vec<MethodFact> = mine.into_iter().filter(|m| m.is_signature && (m.is_virtual || t.is_interface)).collect();
        narrowed(virtuals)
    }

    /// the method on the type, then on the nearest supertypes that declare it.
    pub(super) fn lookup(&self, t: &TypeFact, name: &str, arity: Option<usize>, statics: bool) -> Option<MethodFact> {
        self.lookup_with(t, name, arity, statics, None)
    }

    /// `lookup` for a call: overloads of one arity are told apart by the static types of the arguments
    pub(super) fn lookup_call(&self, t: &TypeFact, name: &str, arity: Option<usize>, statics: bool, call: Node) -> Option<MethodFact> {
        let args = call_arguments(call);
        self.lookup_with(t, name, arity, statics, args.as_deref())
    }

    /// `(P1, P2) = (e1, e2)`: the pattern binding `name` against its own expression; None when
    /// the pattern and the value are not tuples of the same length or no component binds `name`.
    pub(super) fn bind_pairs(&self, pattern: Node, value: Node, name: &str) -> Option<Option<Ty>> {
        if value.kind() != "tuple_expression" || pattern.kind() != "tuple_pattern" {
            return None;
        }
        // `_` is an anonymous node: positions count every element, punctuation excluded
        let mut cursor = pattern.walk();
        let pats: Vec<Node> = pattern.children(&mut cursor).filter(|c| !matches!(c.kind(), "(" | ")" | ",")).collect();
        let vals = named_children(value);
        if pats.len() != vals.len() {
            return None;
        }
        let i = pats.iter().position(|p| identifiers(*p, self.src).iter().any(|b| b == name))?;
        self.bind_pairs(pats[i], vals[i], name).or_else(|| self.bind_pattern(pats[i], name, self.type_of(vals[i], 2)))
    }

    /// the candidates `lookup` hesitates between (the nearest level that declares the name).
    pub(super) fn candidates(&self, t: &TypeFact, name: &str, arity: Option<usize>, statics: bool) -> Vec<MethodFact> {
        let mut level = vec![t.id];
        let mut seen: HashSet<NodeId> = HashSet::new();
        for _ in 0..MAX_DEPTH {
            let mut found: Vec<MethodFact> = Vec::new();
            for id in &level {
                let Some((f, tn)) = self.facts.type_of_id.get(id) else { continue };
                if *f != self.ctx.family {
                    continue;
                }
                let Some(fact) = self.facts.types.get(&(*f, tn.clone())).and_then(|all| all.iter().find(|x| x.id == *id)) else { continue };
                found.extend(self.own_methods(fact, name, arity, statics));
            }
            found.sort_by_key(|m| m.id);
            found.dedup_by_key(|m| m.id);
            if !found.is_empty() {
                return found;
            }
            let next: Vec<NodeId> = level.iter().flat_map(|id| self.supertypes(*id)).filter(|id| seen.insert(*id)).collect();
            if next.is_empty() {
                return Vec::new();
            }
            level = next;
        }
        Vec::new()
    }

    /// the method a call reaches, or, when overloads stay ambiguous but all return the same written
    /// type, one of them (it types the value, never an edge).
    pub(super) fn returning_call(&self, t: &TypeFact, name: &str, arity: Option<usize>, statics: bool, call: Node) -> Option<MethodFact> {
        if let Some(m) = self.lookup_call(t, name, arity, statics, call) {
            return Some(m);
        }
        let all = self.candidates(t, name, arity, statics);
        if all.len() < 2 {
            return None;
        }
        let first = all[0].return_type.clone()?;
        if all.iter().all(|m| m.return_type.as_deref() == Some(first.as_str()) && m.path == all[0].path) {
            return Some(all[0].clone());
        }
        // definitions in several files (one per platform) returning the same repository type
        let node = self.returned(&all[0], t)?.node?;
        all.iter().all(|m| self.returned(m, t).and_then(|r| r.node) == Some(node)).then(|| all[0].clone())
    }

    pub(super) fn lookup_with(&self, t: &TypeFact, name: &str, arity: Option<usize>, statics: bool, args: Option<&[Node]>) -> Option<MethodFact> {
        if self.ctx.family == Family::Go && !t.is_interface {
            return self.go_method(t, name);
        }
        let mut brought: Vec<MethodFact> = Vec::new();
        let mut level = vec![t.id];
        let mut seen: HashSet<NodeId> = HashSet::new();
        for _ in 0..MAX_DEPTH {
            let mut found: Vec<MethodFact> = Vec::new();
            for id in &level {
                let Some((f, tn)) = self.facts.type_of_id.get(id) else { continue };
                if *f != self.ctx.family {
                    continue;
                }
                let Some(fact) = self.facts.types.get(&(*f, tn.clone())).and_then(|all| all.iter().find(|x| x.id == *id)) else { continue };
                found.extend(self.own_methods(fact, name, arity, statics));
            }
            let brings = !brought.is_empty();
            found.append(&mut brought);
            // (LOST-CPP-01: the overloads that take another number of arguments are out)
            if let Some(n) = arity.filter(|_| brings && self.ctx.family == Family::Cpp) {
                if found.iter().any(|m| arity_fits(m, n)) {
                    found.retain(|m| arity_fits(m, n));
                }
            }
            found.sort_by_key(|m| m.id);
            found.dedup_by_key(|m| m.id);
            // CPP-06: `using B::f;` in the class adds the functions of its bases to its own
            if self.ctx.family == Family::Cpp && level.iter().any(|id| self.facts.cpp_member_usings.get(id).is_some_and(|all| all.iter().any(|n| n == name || n == "*"))) {
                let next: Vec<NodeId> = level.iter().flat_map(|id| self.supertypes(*id)).filter(|id| seen.insert(*id)).collect();
                if next.is_empty() || level.iter().any(|id| self.facts.cpp_foreign_bases.get(id).is_some_and(|all| all.len() > next.len())) {
                    return None;
                }
                brought = found;
                level = next;
                continue;
            }
            match found.len() {
                1 => return found.pop(),
                0 => {}
                _ if self.ctx.family == Family::Rust => {
                    let picked = self.rust_inherent_first(&found).or_else(|| self.rust_by_argument(&found, args?));
                    if picked.is_none() {
                        self.note_alternatives(name, &found);
                    }
                    return picked;
                }
                _ => {
                    let picked = args.and_then(|a| self.pick_overload(&found, a));
                    if picked.is_none() && self.ctx.family == Family::Cpp {
                        self.note_alternatives(name, &found);
                    }
                    return picked;
                }
            }
            let next: Vec<NodeId> = level.iter().flat_map(|id| self.supertypes(*id)).filter(|id| seen.insert(*id)).collect();
            if next.is_empty() {
                return None;
            }
            level = next;
        }
        None
    }

    /// records the definitions of an ambiguous member lookup when they are build alternatives: Rust
    /// methods each under its own `cfg` predicates; C++ definitions of one declaration in different source files
    /// (none the caller's, same scope and parameters: `Env::Default` in `env_posix.cc` and `env_windows.cc`).
    pub(super) fn note_alternatives(&self, name: &str, found: &[MethodFact]) {
        let defs: Vec<&MethodFact> = found.iter().filter(|m| !m.is_signature && !m.is_deleted).collect();
        let alternatives = defs.len() >= 2 && match self.ctx.family {
            // inherent methods only (cheap filter first: trait impls of one name are the usual ambiguity), each file
            // read through the per-file cache
            Family::Rust => defs.iter().all(|m| m.line.is_some() && !m.rust_trait_impl && m.arity == defs[0].arity) && {
                let mut seen: Vec<Vec<String>> = Vec::new();
                defs.iter().all(|m| {
                    let gates = self.with_parsed(&m.path, |root, src| rust_cfg_gates(root, src, m.line?));
                    match gates {
                        Some(g) if !g.is_empty() && !seen.contains(&g) => {
                            seen.push(g);
                            true
                        }
                        _ => false,
                    }
                })
            },
            Family::Cpp => {
                let mut paths: Vec<&str> = defs.iter().map(|m| m.path.as_str()).collect();
                paths.sort_unstable();
                paths.dedup();
                paths.len() == defs.len()
                    && defs.iter().all(|m| cpp_source_file(&m.path) && m.path != self.ctx.path
                        && m.scope == defs[0].scope && m.arity == defs[0].arity && m.param_types == defs[0].param_types)
                    && found.iter().all(|m| m.scope == defs[0].scope)
            }
            _ => false,
        };
        if alternatives {
            self.memo.borrow_mut().alternatives = Some((name.to_owned(), defs.iter().map(|m| m.id).collect()));
        }
    }

    /// the alternatives the site's own member lookup met (the last lookup of the site, same name).
    pub(super) fn noted_alternatives(&self, call: Node) -> Option<Decision> {
        let (name, ids) = self.memo.borrow_mut().alternatives.take()?;
        let called = match shape(self.ctx.family, call, self.src)? {
            Shape::Method { name, .. } | Shape::Path { name, .. } => name,
            _ => return None,
        };
        (called == name).then_some(Decision::Alternatives(ids, "cfg_alternative"))
    }

    /// the one overload every argument fits, or the most specific of several that all fit for
    /// sure; any argument of unknown type that could fit another candidate leaves the call open.
    pub(super) fn pick_overload(&self, found: &[MethodFact], args: &[Node]) -> Option<MethodFact> {
        // only repository classes are compared (converting constructors and conversion operators checked)
        if self.ctx.family != Family::Cpp {
            return None;
        }
        let kinds: Vec<ArgType> = args.iter().map(|a| self.arg_type(*a)).collect();
        let mut fits: Vec<(&MethodFact, bool)> = Vec::new();
        for m in found {
            let params = m.param_types.as_ref()?;
            if params.len() != args.len() || params.iter().any(|p| p.contains("...") || p.contains("&&")) {
                return None;
            }
            let mut sure = true;
            let mut ok = true;
            for (p, a) in params.iter().zip(&kinds) {
                match self.cpp_fits(p, a, m) {
                    Fit::No => {
                        ok = false;
                        break;
                    }
                    Fit::Maybe => sure = false,
                    Fit::Yes => {}
                }
            }
            if ok {
                fits.push((m, sure));
            }
        }
        match fits.len() {
            0 => None,
            1 => Some(fits[0].0.clone()),
            _ => {
                if fits.iter().any(|(_, sure)| !sure) {
                    return None;
                }
                // the most specific: its parameters fit every other candidate's parameters
                let best: Vec<&MethodFact> = fits.iter().map(|(m, _)| *m).filter(|m| {
                    fits.iter().all(|(o, _)| o.id == m.id || m.param_types.as_ref().unwrap().iter().zip(o.param_types.as_ref().unwrap())
                        .all(|(mine, other)| matches!(self.cpp_fits(other, &self.written_arg(mine, m), o), Fit::Yes)))
                }).collect();
                (best.len() == 1).then(|| best[0].clone())
            }
        }
    }

    /// A parameter type taken as an argument type (most-specific comparison).
    pub(super) fn written_arg(&self, written: &str, m: &MethodFact) -> ArgType {
        let simple = simple_type(written);
        if is_primitive(&simple) {
            return ArgType::Named(simple, None);
        }
        let node = parse_type(written).and_then(|t| self.resolve_type_in(&t, &m.place())).map(|t| t.id);
        ArgType::Named(simple, node)
    }

    /// The static type of a C++ argument expression, as far as the syntax and the repository types tell.
    pub(super) fn arg_type(&self, arg: Node) -> ArgType {
        let src = self.src;
        let kind = arg.kind();
        let literal = match kind {
            "string_literal" | "raw_string_literal" | "concatenated_string" => Some("String"),
            "true" | "false" => Some("boolean"),
            "char_literal" => Some("char"),
            "number_literal" => {
                let t = text(arg, src);
                Some(if t.ends_with(['l', 'L']) { "long" } else if t.contains(['.', 'e', 'E']) && !t.starts_with("0x") || t.ends_with(['f', 'F']) && !t.starts_with("0x") { if t.ends_with(['f', 'F']) { "float" } else { "double" } } else { "int" })
            }
            "null" | "nullptr" => return ArgType::Null,
            _ => None,
        };
        if let Some(name) = literal {
            return ArgType::Named(name.to_owned(), None);
        }
        if matches!(kind, "cast_expression") {
            if let Some(ty) = arg.child_by_field_name("type") {
                return self.written_here(text(ty, src));
            }
        }
        // C++ `*p` / `&x`: the class of the pointee (pointer-ness is not compared)
        if kind == "pointer_expression" {
            if let Some(inner) = arg.child_by_field_name("argument") {
                return self.arg_type(inner);
            }
        }
        if matches!(kind, "parenthesized_expression") {
            if let Some(inner) = named_children(arg).into_iter().next() {
                return self.arg_type(inner);
            }
        }
        if matches!(kind, "identifier") {
            if let Lookup::Found(d) = self.find_decl(text(arg, src), arg) {
                if let Some(ty) = d.ty.as_deref() {
                    return self.written_here(ty);
                }
            }
        }
        // the written return type of the called method
        if self.syntax.calls.contains(&kind) {
            if let Some(Shape::Method { receiver, name, arity }) = shape(self.ctx.family, arg, src) {
                let method = self.type_of(receiver, 1).filter(|t| t.wraps.is_empty()).and_then(|t| {
                    let fact = self.resolve_type(&t)?;
                    self.returning_call(&fact, &name, Some(arity), t.is_static, arg)
                });
                if let Some(rt) = method.as_ref().and_then(|m| m.return_type.clone()) {
                    let m = method.unwrap();
                    return self.written_at(&rt, &m.path, &m.place().1);
                }
            }
        }
        match self.type_of(arg, 1) {
            Some(ty) if ty.wraps.is_empty() && ty.node.is_some() && !ty.is_static => ArgType::Named(ty.name.clone(), ty.node),
            Some(ty) if ty.wraps.is_empty() && !ty.is_static && ty.name == "[]" => ArgType::Named("[]".to_owned(), None),
            _ => ArgType::Unknown,
        }
    }

    pub(super) fn written_at(&self, written: &str, path: &str, crate_root: &str) -> ArgType {
        let simple = simple_type(written);
        if written.trim_end().ends_with("[]") {
            return ArgType::Named("[]".to_owned(), None);
        }
        if is_primitive(&simple) || simple == "String" {
            return ArgType::Named(simple, None);
        }
        match parse_type(written).and_then(|t| self.resolve_type_at(&t, path, crate_root)) {
            Some(t) => ArgType::Named(t.name.clone(), Some(t.id)),
            None => self.cpp_enumeration(written),
        }
    }

    pub(super) fn written_here(&self, written: &str) -> ArgType {
        let simple = simple_type(written);
        if simple.is_empty() {
            return ArgType::Unknown;
        }
        if written.trim_end().ends_with("[]") {
            return ArgType::Named("[]".to_owned(), None);
        }
        if is_primitive(&simple) || simple == "String" {
            return ArgType::Named(simple, None);
        }
        match parse_type(written).and_then(|t| self.resolved(t)) {
            Some(t) if t.node.is_some() => ArgType::Named(t.name, t.node),
            // C++: a standard library class written with its namespace (`std::string`) is no repository class
            _ if written.contains("std::") && !written.contains('<') => ArgType::Named(simple, None),
            // standard iterator kinds of a container type (`KVMap::const_iterator`)
            _ if CPP_ITERATOR_KINDS.contains(&simple.as_str()) => ArgType::Named(simple, None),
            _ => self.cpp_enumeration(written),
        }
    }

    pub(super) fn is_subtype(&self, sub: NodeId, sup: NodeId) -> bool {
        let mut seen = HashSet::new();
        let mut level = vec![sub];
        for _ in 0..MAX_DEPTH {
            let next: Vec<NodeId> = level.iter().flat_map(|id| self.supertypes(*id)).filter(|id| seen.insert(*id)).collect();
            if next.contains(&sup) {
                return true;
            }
            if next.is_empty() {
                return false;
            }
            level = next;
        }
        false
    }

    /// The declared type of a field of a type (or of its supertypes).
    /// the field `name` of a value of type `ty` whose written type is a type parameter of the
    /// declaration (`struct Boxed<T> { value: T }`): the argument written for it.
    pub(super) fn generic_field(&self, ty: &Ty, t: &TypeFact, name: &str) -> Option<Ty> {
        if !matches!(self.ctx.family, Family::Rust | Family::Go) || ty.args.is_empty() {
            return None;
        }
        // also inside another type (`map: BTreeMap<String, V>`)
        if self.ctx.family == Family::Rust {
            let written = self.class_fields(t).into_iter().find(|(n, _, _)| n == name)?.1?;
            return self.rust_instance_member(t, ty, &written);
        }
        // `v []T` of a `Set[E]`
        if let Some(written) = self.class_fields(t).into_iter().find(|(n, _, _)| n == name).and_then(|f| f.1) {
            let params = self.type_params(self.ctx.family, t);
            if mentions(&written, &params) && params.len() == ty.args.len() {
                return self.typed_text(&self.with_arguments(&written, &params, ty), &t.place());
            }
        }
        let written = self.class_fields(t).into_iter().find(|(n, _, _)| n == name)?.1.and_then(|w| parse_type(&w))?;
        let params = self.type_params(self.ctx.family, t);
        let i = params.iter().position(|p| *p == written.name).filter(|_| written.args.is_empty() && written.qualifier == written.name && params.len() == ty.args.len())?;
        let at = ty.at.clone().unwrap_or_else(|| self.here());
        let mut inner = self.typed_text(&ty.args[i], &at)?;
        let mut wraps = written.wraps;
        wraps.append(&mut inner.wraps);
        inner.wraps = wraps;
        Some(inner)
    }

    pub(super) fn field_type(&self, t: &TypeFact, name: &str, _depth: usize) -> Option<Ty> {
        let mut level = vec![t.clone()];
        let mut seen = HashSet::new();
        for _ in 0..MAX_DEPTH {
            // each written type is resolved in the file declaring the field; an unresolvable one is unknown
            let mut found: Vec<Option<Ty>> = Vec::new();
            let at = |ty: Ty, fact: &TypeFact| -> Option<Ty> {
                let ty = self.with_self(ty, fact);
                // a member alias of a standard container (`typedef std::map<…> FileSystem;`)
                let ty = if self.ctx.family == Family::Cpp { self.cpp_expand(&ty).filter(structural).unwrap_or(ty) } else { ty };
                if ty.node.is_some() {
                    return Some(ty);
                }
                // structural types keep their place; repository types and Rust aliases resolve there
                self.placed(ty, &fact.place())
            };
            for fact in &level {
                if let Some(written) = self.facts.graph_fields.get(&(self.ctx.family, fact.name.clone(), name.to_owned())) {
                    // a collection written without its arguments (the extractor drops them) is read from the syntax
                    let bare = written.len() == 1 && parse_type(&written[0]).is_some_and(|ty| ty.args.is_empty()
                        && (CPP_SEQUENCES.contains(&ty.name.as_str()) || CPP_MAPS.contains(&ty.name.as_str()) || ty.name == "pair"));
                    if written.len() == 1 && !bare {
                        found.push(parse_type(&written[0]).and_then(|ty| at(ty, fact)));
                        continue;
                    }
                }
                for (field, ty, value_owner) in self.class_fields(fact) {
                    // `self.x = None` does not type the attribute
                    if field == name && ty.is_none() && value_owner.as_deref().is_some_and(is_empty_literal) {
                        continue;
                    }
                    if field == name {
                        if let Some(ty) = ty.as_deref().and_then(parse_type) {
                            found.push(at(ty, fact));
                        } else if let Some(value) = value_owner {
                            // a field typed by its initial value: `self.x = T()`
                            found.push(self.type_of_text(&value, fact));
                        }
                    }
                }
            }
            if !found.is_empty() {
                found.dedup();
                return if found.len() == 1 { found.pop().flatten() } else { None };
            }
            if self.ctx.family == Family::Go {
                return self.go_promoted_field(t, name);
            }
            let next: Vec<TypeFact> = level.iter()
                .flat_map(|t| self.supertypes(t.id))
                .filter(|id| seen.insert(*id))
                .filter_map(|id| {
                    let (f, n) = self.facts.type_of_id.get(&id)?;
                    self.facts.types.get(&(*f, n.clone()))?.iter().find(|x| x.id == id).cloned()
                })
                .collect();
            if next.is_empty() {
                return None;
            }
            level = next;
        }
        None
    }

    /// Supertypes from `Extends`/`Implements` edges, plus the Rust traits a type implements by name.
    pub(super) fn supertypes(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = self.facts.supers.get(&id).cloned().unwrap_or_default();
        // the methods of the interfaces a Go interface embeds are its own
        if let (Family::Go, Some(embedded)) = (self.ctx.family, self.facts.go_embedded.get(&id)) {
            if let Some(t) = self.cpp_fact(id) {
                for written in embedded.iter().filter_map(|w| parse_type(w)) {
                    if let Some(inner) = self.resolve_type_in(&written, &t.place()).filter(|x| x.id != id && !out.contains(&x.id)) {
                        out.push(inner.id);
                    }
                }
            }
        }
        if self.ctx.family == Family::Rust {
            if let Some((_, name)) = self.facts.type_of_id.get(&id) {
                for (tr, path, crate_root) in self.facts.rust_impls.get(name).into_iter().flatten() {
                    if let Some(t) = self.resolve_type_at(tr, path, crate_root) {
                        if t.is_interface && !out.contains(&t.id) {
                            out.push(t.id);
                        }
                    }
                }
            }
        }
        out
    }

    pub(super) fn with_self(&self, mut ty: Ty, owner: &TypeFact) -> Ty {
        if ty.is_self {
            ty.name = owner.name.clone();
            ty.node = Some(owner.id);
            ty.is_self = false;
        }
        // `ConfigResult<Self>`, `Vec<Self>`
        if self.ctx.family == Family::Rust {
            for argument in ty.args.iter_mut().filter(|a| a.contains("Self")) {
                *argument = replace_words(argument, &["Self".to_owned()], &[format!("#node:{}:{}", owner.id, owner.name)]);
            }
        }
        ty
    }

    /// A field initialiser of another file, typed only when it is a plain construction `T(…)` / `new T(…)`.
    pub(super) fn type_of_text(&self, value: &str, decl: &TypeFact) -> Option<Ty> {
        let v = value.trim().trim_start_matches("new ").trim();
        let head = v.split('(').next()?.trim();
        if !v.ends_with(')') || head.is_empty() || !head.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':')) {
            return None;
        }
        let ty = parse_type(head)?;
        if !ty.name.chars().next()?.is_uppercase() {
            return None;
        }
        self.resolve_type_in(&ty, &decl.place()).map(|t| Ty { node: Some(t.id), ..ty })
    }

    /// The fields of a type's declaration: (name, written type, initial value text).
    pub(super) fn class_fields(&self, t: &TypeFact) -> Vec<(String, Option<String>, Option<String>)> {
        if let Some(cached) = self.decl_files.borrow().fields.get(&t.id) {
            return cached.clone();
        }
        let mut cache = self.decl_files.borrow_mut();
        if !cache.files.contains_key(&t.path) {
            if cache.order.len() >= CACHE_FILES {
                let old = cache.order.remove(0);
                cache.files.remove(&old);
            }
            cache.order.push(t.path.clone());
            let parsed = parse(self.ctx.family, &t.path);
            cache.files.insert(t.path.clone(), parsed);
        }
        let mut out = Vec::new();
        if let Some(Some(source)) = cache.files.get(&t.path) {
            if let Some(class) = class_at(self.ctx.family, source.tree.root_node(), &source.bytes, t) {
                out = fields(self.ctx.family, class, &source.bytes).into_iter()
                    .map(|d| (d.name, d.ty, d.value.map(|v| text(v, &source.bytes).to_owned())))
                    .collect();
            }
        }
        cache.fields.insert(t.id, out.clone());
        out
    }

    /// Types an expression.
    pub(super) fn type_of<'t>(&self, expr: Node<'t>, depth: usize) -> Option<Ty> {
        if depth > MAX_DEPTH || self.active.get() >= MAX_ACTIVE {
            self.memo.borrow_mut().cuts += 1;
            return None;
        }
        // a result computed from the top is complete; deeper ones may have been cut by the bounds
        let key = (expr.id(), self.owner.clone());
        if let Some(known) = self.memo.borrow().types.get(&key) {
            return known.clone();
        }
        let top = self.active.get() == 0 && depth == 0;
        // an evaluation that grows (calls nested in calls, each read by several rules) reuses the unknowns the
        // bounds left in it, instead of computing them again on every way to them
        let before = {
            let mut memo = self.memo.borrow_mut();
            if self.active.get() == 0 {
                memo.cut_types.clear();
                memo.evaluated = 0;
            }
            memo.evaluated += 1;
            if memo.evaluated > 2000 && memo.cut_types.contains(&key) {
                return None;
            }
            memo.cuts
        };
        self.active.set(self.active.get() + 1);
        let mut ty = self.type_of_inner(expr, depth);
        // `*p`, `p.get()`, `p.as_ref()` reach what the handle holds
        if let Some(ty) = ty.as_mut().filter(|t| t.handle.0.is_some()) {
            let content = match expr.kind() {
                "pointer_expression" | "unary_expression" => text(expr, self.src).starts_with('*'),
                "call_expression" => expr.child_by_field_name("function").and_then(|f| f.child_by_field_name("field"))
                    .is_some_and(|m| matches!(text(m, self.src), "get" | "as_ref" | "as_mut" | "borrow" | "borrow_mut" | "deref" | "deref_mut")),
                _ => false,
            };
            if content {
                ty.handle = Handle(None);
            }
        }
        self.active.set(self.active.get() - 1);
        let mut memo = self.memo.borrow_mut();
        // (an unknown no bound took part in is unknown on every way)
        if ty.is_some() || top || memo.cuts == before {
            memo.types.insert(key, ty.clone());
        } else {
            memo.cut_types.insert(key);
        }
        drop(memo);
        ty
    }

    /// types the calls nested in `call` (a long chain, calls in the arguments of calls) from the innermost
    /// outwards, so that no evaluation goes deeper than the bounds and none is made twice.
    pub(super) fn warm(&self, call: Node) {
        let mut inner: Vec<Node> = Vec::new();
        let mut n = call;
        loop {
            // the longest part of a call chain or of nested arguments is the one that holds the other calls
            let Some(next) = named_children(n).into_iter().max_by_key(|c| c.end_byte() - c.start_byte()) else { break };
            if self.syntax.calls.contains(&next.kind()) {
                if self.memo.borrow().types.contains_key(&(next.id(), self.owner.clone())) {
                    break;
                }
                inner.push(next);
            }
            n = next;
        }
        if inner.len() > 4 {
            for n in inner.into_iter().rev() {
                self.type_of(n, 0);
            }
        }
    }

    pub(super) fn type_of_inner<'t>(&self, expr: Node<'t>, depth: usize) -> Option<Ty> {
        let f = self.ctx.family;
        let src = self.src;
        let field = |n: Node<'t>, name: &str| -> Option<Node<'t>> { n.child_by_field_name(name) };
        let kind = expr.kind();
        // `E::V`, `E::V(…)`, `E::V { … }` is a value of the repository enum `E`
        if f == Family::Rust && matches!(kind, "scoped_identifier" | "call_expression" | "struct_expression") {
            if let Some(ty) = self.rust_variant_value(expr) {
                return Some(ty);
            }
        }
        // `ns::g` naming a variable declared at the level of namespace `ns` in this file
        if f == Family::Cpp && kind == "qualified_identifier" {
            let (scope, name) = (field(expr, "scope")?, field(expr, "name")?);
            if scope.kind() != "namespace_identifier" || name.kind() != "identifier" {
                return None;
            }
            let written = cpp_namespace_variable(expr, text(scope, src), text(name, src), src)?;
            return self.resolved(parse_type(&written)?);
        }
        // C++: `v[i]` on a standard sequence or map is its element or mapped value, written where the container is
        if f == Family::Cpp && kind == "subscript_expression" {
            let base = self.type_of(field(expr, "argument")?, depth + 1)?;
            let element = if CPP_SEQUENCES.contains(&base.name.as_str()) {
                base.args.first()?
            } else if CPP_MAPS.contains(&base.name.as_str()) {
                base.args.get(1)?
            } else {
                // `T a[N]` / `T* p` indexed is a `T`, unless the class overloads `operator[]`
                // and the indexed name is not declared as a pointer or an array
                let t = self.resolve_type(&base)?;
                if !base.wraps.is_empty() {
                    return None;
                }
                let indirect = field(expr, "argument").is_some_and(|a| a.kind() == "identifier" && cpp_declared_indirect(a, src));
                if !indirect && !self.candidates(&t, "operator[]", None, false).is_empty() {
                    return None;
                }
                return Some(base);
            };
            let at = base.at.clone().unwrap_or_else(|| self.here());
            return self.placed(parse_type(element)?, &at);
        }
        // `static_cast<T*>(x)`, `reinterpret_cast<T*>(x)`, … are a `T`
        if f == Family::Cpp && kind == "call_expression" {
            if let Some(function) = field(expr, "function").filter(|n| n.kind() == "template_function") {
                let name = field(function, "name").map(|n| text(n, src)).unwrap_or("");
                if matches!(name, "static_cast" | "reinterpret_cast" | "dynamic_cast" | "const_cast") {
                    let written = field(function, "arguments").and_then(|a| named_children(a).into_iter().next())?;
                    return self.resolved(parse_type(text(written, src))?);
                }
            }
        }
        // `(id, n)`: a tuple of the typed components (repository types by node, others unknown)
        if f == Family::Rust && kind == "tuple_expression" {
            let parts = named_children(expr);
            let mut any = false;
            let args: Vec<String> = parts.iter().map(|p| match self.type_of(*p, depth + 1) {
                Some(t) if t.wraps.is_empty() && t.node.is_some() => {
                    any = true;
                    format!("#node:{}:{}", t.node.unwrap_or_default(), t.name)
                }
                _ => "_".to_owned(),
            }).collect();
            if !any || parts.len() < 2 {
                return None;
            }
            return Some(Ty { args, at: Some(self.here()), ..Ty::named(TUPLE) });
        }
        // `match e { Ok(n) => n, … }`: every arm has the type of the arm that yields the content
        if f == Family::Rust && kind == "match_expression" && self.rust_match_binds(expr) {
            let scrutinee = self.type_of(field(expr, "value")?, depth + 1)?;
            let body = field(expr, "body")?;
            for arm in named_children(body).into_iter().filter(|a| a.kind() == "match_arm") {
                let (Some(pattern), Some(value)) = (field(arm, "pattern"), field(arm, "value")) else { continue };
                let pattern = named_children(pattern).into_iter().next().unwrap_or(pattern);
                if pattern.kind() != "tuple_struct_pattern" || value.kind() != "identifier" {
                    continue;
                }
                if let Some(Some(ty)) = self.bind_pattern(pattern, text(value, src), Some(scrutinee.clone())) {
                    return Some(ty);
                }
            }
            return None;
        }
        // a `match` whose arms' values all have one type (diverging arms left out)
        if f == Family::Rust && kind == "match_expression" {
            let arms: Vec<Node> = named_children(field(expr, "body")?).into_iter().filter(|a| a.kind() == "match_arm").filter_map(|a| field(a, "value")).collect();
            return self.rust_branches_type(arms, depth);
        }
        // `if c { a } else { b }` (and `else if` chains) when every branch's final expression has
        // the same type
        if f == Family::Rust && kind == "if_expression" {
            let mut branches = Vec::new();
            let mut n = expr;
            loop {
                branches.push(field(n, "consequence")?);
                let alternative = field(n, "alternative")?;
                let next = named_children(alternative).into_iter().next()?;
                match next.kind() {
                    "if_expression" => n = next,
                    "block" => {
                        branches.push(next);
                        break;
                    }
                    _ => return None,
                }
            }
            return self.rust_branches_type(branches, depth);
        }
        // a Rust operator on a repository type is the method of its trait, by its written result
        if f == Family::Rust && matches!(kind, "binary_expression" | "index_expression") {
            let (object, method) = if kind == "index_expression" {
                (named_children(expr).into_iter().next()?, "index")
            } else {
                let method = match text(field(expr, "operator")?, src) {
                    "+" => "add",
                    "-" => "sub",
                    "*" => "mul",
                    "/" => "div",
                    "%" => "rem",
                    _ => return None,
                };
                (field(expr, "left")?, method)
            };
            if let Some(t) = self.type_of(object, depth + 1).filter(|t| t.wraps.is_empty() && !structural(t)).and_then(|t| self.resolve_type(&t)) {
                let found = self.own_methods(&t, method, None, false);
                let [one] = &found[..] else { return None };
                return self.returned(one, &t).filter(|r| r.node.is_some());
            }
        }
        // `xs[i]` / `m[k]` in the other languages
        let indexed = match (f, kind) {
            (Family::Go, "index_expression") => field(expr, "operand"),
            (Family::Rust, "index_expression") => named_children(expr).into_iter().next(),
            _ => None,
        };
        if let Some(base) = indexed {
            let mut base = self.type_of(base, depth + 1)?;
            // a defined slice or map type is indexed as its underlying type
            base = self.go_underlying(base);
            // a Rust range index (`v[1..]`) is a slice, not an element (of a `Vec`/slice/array, the
            // slice of its elements)
            if f == Family::Rust && named_children(expr).get(1).is_some_and(|i| i.kind() == "range_expression") {
                if base.wraps.is_empty() && matches!(base.name.as_str(), "Vec" | "[]") && base.args.len() == 1 {
                    let at = base.at.clone().unwrap_or_else(|| self.here());
                    return Some(Ty { name: "[]".to_owned(), at: Some(at), ..base });
                }
                return None;
            }
            let (_, element) = element_texts(&base)?;
            let at = base.at.clone().unwrap_or_else(|| self.here());
            return self.typed_text(&element, &at);
        }
        // transparent forms
        match kind {
            // `vec![e, …]` (read as `&[e, …]`), `&[e, …]`
            "reference_expression" if f == Family::Rust && named_children(expr).first().is_some_and(|a| a.kind() == "array_expression") => {
                let array = named_children(expr).into_iter().next()?;
                let element = named_children(array).into_iter().find(|n| n.kind() != "attribute_item")?;
                let element = self.type_of(element, depth + 1)?;
                return Some(Ty { args: vec![self.portable(&element)?], at: Some(self.here()), ..Ty::named("Vec") });
            }
            "parenthesized_expression" | "await_expression" | "non_null_expression" | "reference_expression" | "pointer_expression" | "parenthesized" => {
                let inner = field(expr, "value").or_else(|| field(expr, "argument")).or_else(|| named_children(expr).into_iter().next())?;
                return self.type_of(inner, depth + 1);
            }
            "unary_expression" if f == Family::Rust && text(expr, src).starts_with('*') || f == Family::Go && text(expr, src).starts_with(['&', '*']) => {
                let inner = field(expr, "operand").or_else(|| named_children(expr).into_iter().next())?;
                let ty = self.type_of(inner, depth + 1)?;
                // RS-03: `*x` of a type with a `deref` of its own is its target, unless `x` is a reference
                if f == Family::Rust && ty.wraps.is_empty() && ty.handle.0.is_none() && !self.rust_reference(inner)
                    && self.resolve_type(&ty).is_some_and(|t| !self.own_methods(&t, "deref", None, false).is_empty()) {
                    return None;
                }
                return Some(ty);
            }
            "unary_expression" if f == Family::Go && text(expr, src).starts_with("<-") => {
                let base = self.go_underlying(self.type_of(field(expr, "operand")?, depth + 1)?);
                if base.name != "chan" {
                    return None;
                }
                let at = base.at.clone().unwrap_or_else(|| self.here());
                return self.typed_text(base.args.first()?, &at);
            }
            "try_expression" => {
                let mut ty = self.type_of(named_children(expr).into_iter().next()?, depth + 1)?;
                return match ty.wraps.first().map(String::as_str) {
                    Some("Option" | "Result" | "LockResult" | "io::Result") => {
                        ty.wraps.remove(0);
                        Some(ty)
                    }
                    _ => None,
                };
            }
            "this" | "self" => return self.owner_ty(),
            "as_expression" | "cast_expression" | "type_cast_expression" | "satisfies_expression" | "type_assertion_expression" => {
                let ty = field(expr, "type").or_else(|| named_children(expr).into_iter().last())?;
                return parse_type(text(ty, src)).map(|t| self.owner_self(t));
            }
            "struct_expression" | "composite_literal" => {
                let name = field(expr, "name").or_else(|| field(expr, "type"))?;
                return self.resolved(parse_type(text(name, src))?);
            }
            "identifier" | "field_identifier" | "self_expression" => {
                let name = text(expr, src);
                return self.type_of_name(name, expr, depth);
            }
            _ => {}
        }
        if f == Family::Go {
            if let Some(written) = self.go_conversion(expr) {
                return self.typed_text(&written, &self.here()).or_else(|| self.go_instantiated(expr));
            }
            if let Some(ty) = self.go_instantiated(expr) {
                return Some(ty);
            }
        }
        if self.syntax.calls.contains(&kind) {
            return self.type_of_call(expr, depth);
        }
        // member access
        let member = match (f, kind) {
            (Family::Rust, "field_expression") => Some((field(expr, "value")?, field(expr, "field")?)),
            (Family::Cpp, "field_expression") => Some((field(expr, "argument")?, field(expr, "field")?)),
            (Family::Go, "selector_expression") => Some((field(expr, "operand")?, field(expr, "field")?)),
            _ => None,
        };
        if let Some((object, name)) = member {
            // `lib.Shared`, a package-level variable of an imported package
            if let Some(directory) = self.go_package(object) {
                let (written, path) = self.go_package_var_in(directory?, text(name, src))?;
                return self.typed_text(&written, &(path, self.ctx.crate_root.clone()));
            }
            let receiver = self.type_of(object, depth + 1)?;
            if receiver.name == TUPLE && receiver.wraps.is_empty() {
                let at = receiver.at.clone().unwrap_or_else(|| self.here());
                return self.typed_text(receiver.args.get(text(name, src).parse::<usize>().ok()?)?, &at);
            }
            if !receiver.wraps.is_empty() || receiver.is_static {
                return None;
            }
            // a field of an anonymous struct, by its declaration in the field list
            if f == Family::Go && receiver.name == GO_STRUCT {
                let at = receiver.at.clone().unwrap_or_else(|| self.here());
                return self.typed_text(&go_rules::anonymous_field(&receiver.args[0], text(name, src))?, &at);
            }
            // `std::pair<A, B>::first` / `second`
            if f == Family::Cpp && receiver.name == "pair" && receiver.args.len() == 2 && receiver.wraps.is_empty() {
                let at = receiver.at.clone().unwrap_or_else(|| self.here());
                return match text(name, src) {
                    "first" => self.typed_text(&receiver.args[0], &at),
                    "second" => self.typed_text(&receiver.args[1], &at),
                    _ => None,
                };
            }
            let t = self.resolve_type(&receiver)?;
            if let Some(ty) = self.generic_field(&receiver, &t, text(name, src)) {
                return Some(ty);
            }
            if let Some(ty) = self.field_type(&t, text(name, src), depth + 1).and_then(|ty| self.resolved(ty)) {
                return Some(ty);
            }
            // a field of the target of the type's `Deref`
            if f == Family::Rust && !self.class_fields(&t).iter().any(|(n, _, _)| n == text(name, src)) {
                let target = self.rust_deref(&t)?;
                return self.field_type(&target, text(name, src), depth + 1).and_then(|ty| self.resolved(ty));
            }
            return None;
        }
        None
    }

    pub(super) fn owner_ty(&self) -> Option<Ty> {
        let written = self.owner.as_deref()?;
        // `class VersionSet::Builder { … }`: the class is `Builder`, written with its scope
        let owner = written.rsplit("::").next().unwrap_or(written);
        if owner != written && self.ctx.family == Family::Cpp {
            let all: Vec<&TypeFact> = self.facts.types.get(&(Family::Cpp, owner.to_owned()))
                .map(|all| all.iter().filter(|t| t.enclosing.as_deref() == written.rsplit_once("::").map(|(o, _)| o.rsplit("::").next().unwrap_or(o))).collect())
                .unwrap_or_default();
            let here: Vec<&&TypeFact> = all.iter().filter(|t| t.path == self.ctx.path).collect();
            let t = match (here.len(), all.len()) {
                (1, _) => Some(*here[0]),
                (0, 1) => Some(all[0]),
                _ => None,
            };
            if let Some(t) = t {
                return Some(Ty { node: Some(t.id), ..Ty::named(&t.name) });
            }
        }
        // the caller's qualified scope names its class exactly among homonyms
        if let Some(scope) = self.owner_scope.as_deref() {
            // homonym classes of one scope in several files (one `Benchmark` per benchmark
            // program): the caller's file decides, else only a single one
            let all: Vec<&TypeFact> = self.facts.types.get(&(Family::Cpp, owner.to_owned()))
                .map(|all| all.iter().filter(|t| cpp_scope(&t.qualified) == scope).collect()).unwrap_or_default();
            let here: Vec<&&TypeFact> = all.iter().filter(|t| t.path == self.ctx.path).collect();
            let t = match (here.len(), all.len()) {
                (1, _) => Some(*here[0]),
                (0, 1) => Some(all[0]),
                _ => None,
            };
            if let Some(t) = t {
                return Some(Ty { node: Some(t.id), ..Ty::named(&t.name) });
            }
        }
        self.resolved(Ty::named(owner))
    }

    pub(super) fn owner_self(&self, ty: Ty) -> Ty {
        if ty.is_self {
            if let Some(owner) = self.owner_ty() {
                return Ty { wraps: ty.wraps, ..owner };
            }
        }
        ty
    }

    /// A type resolved to its unique repository node (or `None`).
    pub(super) fn resolved(&self, ty: Ty) -> Option<Ty> {
        let ty = self.owner_self(ty);
        if ty.node.is_some() {
            return Some(ty);
        }
        if structural(&ty) {
            let here = self.here();
            return self.placed(ty, &here);
        }
        match self.resolve_type(&ty) {
            Some(t) => Some(Ty { node: Some(t.id), name: t.name.clone(), ..ty }),
            // a type alias in scope
            None => self.rust_alias(&ty, &self.here()).or_else(|| self.go_local_definition(&ty, &self.here())),
        }
    }

    /// The repository trait among written bounds, when there is exactly one.
    pub(super) fn single_bound(&self, bounds: Vec<String>) -> Option<Ty> {
        let mut repo: Vec<Ty> = bounds.iter().filter_map(|b| parse_type(b)).filter_map(|t| self.resolved(t)).collect();
        repo.sort_by_key(|t| t.node);
        repo.dedup_by_key(|t| t.node);
        (repo.len() == 1).then(|| repo.remove(0))
    }

    pub(super) fn type_of_name(&self, name: &str, at: Node, depth: usize) -> Option<Ty> {
        match self.find_decl(name, at) {
            Lookup::Found(decl) => {
                // R2-GO-03: a variable written with an interface literal is not of the type of its first value
                if self.ctx.family == Family::Go && decl.ty.as_deref().is_some_and(|t| parse_type(t).is_none()) {
                    return None;
                }
                let local = (self.ctx.family == Family::Cpp).then_some(decl.ty.as_deref()).flatten().and_then(parse_type)
                    .filter(|t| !t.qualifier.contains("::") && t.node.is_none()).and_then(|t| Some((self.cpp_block_type(&t.name, at)?, t)));
                if let Some((found, written)) = local {
                    let mut ty = found.as_deref().and_then(parse_type)?;
                    ty.wraps.splice(0..0, written.wraps);
                    return self.resolved(ty);
                }
                if let Some(ty) = decl.ty.as_deref().and_then(parse_type) {
                    // `let v: Vec<_> = it.collect();` takes the item of the iterator
                    if self.ctx.family == Family::Rust && ty.wraps.is_empty() && ty.args.iter().any(|a| a.trim() == "_") {
                        return decl.value.and_then(|v| self.rust_collected(&ty, v, depth + 1));
                    }
                    // a type parameter is typed by its only repository trait bound
                    if self.ctx.family == Family::Rust && ty.wraps.is_empty() && !ty.qualifier.contains("::") {
                        if let Some(bounds) = self.rust_bounds(&ty.name, at) {
                            return self.single_bound(bounds);
                        }
                    }
                    return self.resolved(ty);
                }
                if decl.constructs {
                    return None;
                }
                // `let mut v = Vec::new();` takes the type of the first `&mut v` parameter
                if self.ctx.family == Family::Rust {
                    if let Some(value) = decl.value.filter(|v| matches!(text(*v, self.src).replace(' ', "").as_str(), "Vec::new()" | "vec![]") || text(*v, self.src).starts_with("Vec::with_capacity(")) {
                        return self.rust_vec_from_use(name, value).or_else(|| self.rust_vec_from_push(name, value, depth));
                    }
                    // other standard collections filled by `push`/`push_back`/`insert`
                    if let Some(value) = decl.value.filter(|v| matches!(text(*v, self.src).replace(' ', "").as_str(), "BinaryHeap::new()" | "VecDeque::new()" | "HashSet::new()" | "BTreeSet::new()")) {
                        let collection = text(value, self.src).split("::").next().unwrap_or("").trim().to_owned();
                        let mut ty = self.rust_vec_from_push(name, value, depth)?;
                        ty.name = collection;
                        return Some(ty);
                    }
                    // `let x;` typed by its single later assignment `x = e;`
                    if decl.value.is_none() {
                        let value = self.rust_late_assignment(name, at)?;
                        return self.type_of(value, depth + 1);
                    }
                }
                return self.type_of(decl.value?, depth + 1);
            }
            Lookup::Typed(ty) => return Some(ty),
            Lookup::Shadowed => return None,
            Lookup::Missing => {}
        }
        // a `static`/`const` item of the enclosing modules of the file, by its written type
        // (also an item of an enclosing block, visible in the whole block)
        if self.ctx.family == Family::Rust && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
            let mut n = at;
            while let Some(parent) = n.parent() {
                if matches!(parent.kind(), "source_file" | "declaration_list" | "block") {
                    let item = named_children(parent).into_iter().find(|i| matches!(i.kind(), "static_item" | "const_item")
                        && i.child_by_field_name("name").is_some_and(|x| text(x, self.src) == name));
                    if let Some(item) = item {
                        let written = text(item.child_by_field_name("type")?, self.src);
                        return self.resolved(parse_type(written)?);
                    }
                }
                n = parent;
            }
        }
        if self.ctx.family == Family::Go {
            if let Some((written, path)) = self.go_package_var(name) {
                return self.typed_text(&written, &(path, self.ctx.crate_root.clone()));
            }
        }
        // an implicit field of the enclosing class
        if self.syntax.implicit_member {
            if let Some(owner) = self.owner_ty() {
                let t = self.resolve_type(&owner)?;
                if let Some(ty) = self.field_type(&t, name, depth + 1) {
                    return self.resolved(ty);
                }
            }
        }
        // a type name used as a value: static access
        if name.chars().next()?.is_uppercase() {
            let mut ty = self.resolved(Ty::named(name))?;
            ty.is_static = true;
            return Some(ty);
        }
        None
    }

    pub(super) fn type_of_call(&self, call: Node, depth: usize) -> Option<Ty> {
        // `serde_json::from_str::<T>(…)`, `s.parse::<T>()`: a `Result` of the written `T`
        if self.ctx.family == Family::Rust {
            if let Some(generic) = call.child_by_field_name("function").filter(|f| f.kind() == "generic_function") {
                let inner = generic.child_by_field_name("function")?;
                let name = match inner.kind() {
                    "field_expression" => inner.child_by_field_name("field").map(|n| text(n, self.src)),
                    "scoped_identifier" => inner.child_by_field_name("name").map(|n| text(n, self.src)),
                    _ => None,
                };
                if matches!(name, Some("from_str" | "from_value" | "from_slice" | "from_reader" | "from_bytes" | "parse")) {
                    let args = named_children(generic.child_by_field_name("type_arguments")?);
                    let [written] = args[..] else { return None };
                    let mut ty = self.resolved(parse_type(text(written, self.src))?)?;
                    if ty.node.is_none() || !ty.wraps.is_empty() {
                        return None;
                    }
                    ty.wraps.insert(0, "Result".to_owned());
                    return Some(ty);
                }
            }
        }
        // a call of a value of a written function type (a field, an element, a variable)
        if self.ctx.family == Family::Go {
            if let Some((written, at)) = call.child_by_field_name("function").and_then(|f| self.go_function_type(f, depth + 1)) {
                return go_rules::function_result(&written).and_then(|r| self.typed_text(&r, &at));
            }
        }
        let shape = shape(self.ctx.family, call, self.src)?;
        match shape {
            Shape::New { ty, .. } => self.resolved(parse_type(&ty)?),
            Shape::Path { qualifier, name, arity } => {
                if self.ctx.family == Family::Rust {
                    // written wrapper constructors keep the argument's type
                    let wrapper = qualifier.rsplit("::").next().unwrap_or(&qualifier).trim();
                    let first = || call.child_by_field_name("arguments").and_then(|a| named_children(a).into_iter().next());
                    if matches!(wrapper, "Arc" | "Rc" | "Box") && matches!(name.as_str(), "new" | "clone" | "from" | "pin") {
                        let mut ty = self.type_of(first()?, depth + 1)?;
                        ty.handle = Handle(DEREF.iter().find(|h| **h == wrapper).copied().filter(|_| ty.wraps.is_empty()));
                        return Some(ty);
                    }
                    if matches!(wrapper, "Mutex" | "RwLock" | "RefCell" | "Cell") && name == "new" {
                        let mut ty = self.type_of(first()?, depth + 1)?;
                        ty.wraps.insert(0, wrapper.to_owned());
                        return Some(ty);
                    }
                    // `tokio::time::timeout(d, fut)` / `timeout_at(t, fut)` (awaited) is a `Result` of
                    // the future's output
                    if matches!(qualifier.replace(' ', "").as_str(), "tokio::time" | "time") && matches!(name.as_str(), "timeout" | "timeout_at") && arity == 2 {
                        let fut = named_children(call.child_by_field_name("arguments")?).into_iter().nth(1)?;
                        let mut ty = self.type_of(fut, depth + 1)?;
                        ty.wraps.insert(0, "Result".to_owned());
                        return Some(ty);
                    }
                }
                // Rust: only `T::f()` / `Self::f()` with `T` a type name in scope types a value, or
                // `crate::m::T::f()` / `krate::m::T::f()` with a single `T` in that crate
                // `crate::m::f()` / `krate::m::f()` returns what the module's function returns (a
                // type only: the edge stays with the Rust module resolver)
                let written = format!("{}::{name}", qualifier.split_whitespace().collect::<String>());
                if let Some(id) = (self.ctx.family == Family::Rust).then(|| self.rust_path_function(&written)).flatten() {
                    let function = self.facts.rust_function(id)?.clone();
                    return self.rust_generic_result(&function, call, depth).or_else(|| self.function_result(&function));
                }
                let head = qualifier.trim().trim_start_matches("::").split("::").next().unwrap_or("").trim();
                let known_head = head == "crate" || self.facts.functions.get(&(Family::Rust, name.clone()))
                    .is_some_and(|all| all.iter().any(|m| rust_manifest_name(&m.crate_root).as_deref() == Some(head)));
                if self.ctx.family == Family::Rust && qualifier.contains("::") && known_head
                    && qualifier.rsplit("::").next().is_some_and(|l| l.trim().starts_with(|c: char| c.is_ascii_lowercase())) {
                    let Some(Decision::Edge(id, _)) = self.rust_macro_path(call) else { return None };
                    let function = self.facts.functions.get(&(Family::Rust, name))?.iter().find(|m| m.id == id)?.clone();
                    return self.function_result(&function);
                }
                if self.ctx.family == Family::Rust {
                    if let Some(ty) = self.rust_associated_value(&qualifier, &name, arity) {
                        return Some(ty);
                    }
                    if self.rust_path_type(&qualifier).is_some_and(|t| t.handle.0.is_some() || !t.wraps.is_empty()) {
                        return None;
                    }
                }
                if self.ctx.family == Family::Rust && qualifier.contains("::") {
                    let t = self.rust_path_owner(&qualifier)?;
                    let method = self.returning_call(&t, &name, Some(arity), true, call)?;
                    return self.returned(&method, &t);
                }
                // `ns::f()` returns what the namespace's function returns
                if self.ctx.family == Family::Cpp && self.resolved(parse_type(&qualifier)?).and_then(|t| self.resolve_type(&t)).is_none() {
                    if let Some(function) = self.cpp_free_function_in(Some(&qualifier), &name, arity, call) {
                        return self.function_result(&function);
                    }
                    let t = self.resolve_type(&Ty { qualifier: format!("{qualifier}::{name}"), ..Ty::named(&name) })?;
                    return Some(Ty { node: Some(t.id), ..Ty::named(&t.name) });
                }
                let owner = self.resolved(parse_type(&qualifier)?)?;
                let t = self.resolve_type(&owner)?;
                // definitions of one static method in several files (one per platform:
                // `Env::Default`) type the value when they agree on the result
                let method = self.returning_call(&t, &name, Some(arity), true, call)?;
                self.returned(&method, &t)
            }
            Shape::Free { name, arity } => {
                if self.ctx.family == Family::Rust && matches!(name.as_str(), "Some" | "Ok") && arity == 1 {
                    let mut ty = self.type_of(named_children(call.child_by_field_name("arguments")?).into_iter().next()?, depth + 1)?;
                    ty.wraps.insert(0, if name == "Some" { "Option" } else { "Result" }.to_owned());
                    return Some(ty);
                }
                // an implicit member call (`dbfull()->…`) types the chain by its return type
                if self.syntax.implicit_member && matches!(self.find_decl(&name, call), Lookup::Missing) {
                    if let Some(t) = self.owner_ty().and_then(|o| self.resolve_type(&o)) {
                        if let Some(method) = self.lookup(&t, &name, Some(arity), false).filter(|_| !self.cpp_from_dependent_base(&t, &name)) {
                            return self.returned(&method, &t);
                        }
                    }
                }
                // a local bound to a function literal returns its written result
                if self.ctx.family == Family::Go {
                    if let Lookup::Found(decl) = self.find_decl(&name, call) {
                        // `f func(…) T` written as a parameter or a variable
                        if let Some(written) = decl.ty.as_deref().and_then(|t| t.trim().strip_prefix("func")) {
                            let (mut depth, mut end) = (0i32, None);
                            for (i, c) in written.char_indices() {
                                depth += i32::from(c == '(') - i32::from(c == ')');
                                if depth == 0 {
                                    end = Some(i + c.len_utf8());
                                    break;
                                }
                            }
                            return parse_type(written[end?..].trim()).and_then(|t| self.resolved(t));
                        }
                        let result = decl.value.filter(|v| v.kind() == "func_literal").and_then(|v| v.child_by_field_name("result"));
                        return result.and_then(|r| parse_type(text(r, self.src))).and_then(|t| self.resolved(t));
                    }
                }
                // `new(T)` points to a `T`, `make(T, …)` is a `T` (the builtins)
                if self.ctx.family == Family::Go && (name == "new" && arity == 1 || name == "make") && matches!(self.find_decl(&name, call), Lookup::Missing) {
                    let arg = named_children(call.child_by_field_name("arguments")?).into_iter().next()?;
                    // `new(v)`, `new(f(x))` points to what the expression is
                    return self.typed_text(text(arg, self.src), &self.here()).or_else(|| (name == "new").then(|| match arg.kind() {
                        "type_identifier" => self.type_of_name(text(arg, self.src), arg, depth + 1),
                        _ => self.type_of(arg, depth + 1),
                    }).flatten());
                }
                if self.ctx.family == Family::Go && arity >= 1 && matches!(self.find_decl(&name, call), Lookup::Missing) {
                    // `T(x)` is a `T`; `append(xs, …)` is what `xs` is
                    if let Some(ty) = self.resolved(Ty::named(&name)).filter(|t| t.node.is_some()) {
                        return Some(ty);
                    }
                    if name == "append" && self.free_function(&name, None).is_none() {
                        return self.type_of(call_arguments(call)?.into_iter().next()?, depth + 1);
                    }
                }
                // a value of a written function type (`f: impl Fn() -> T`, `&dyn Fn(A) -> T`,
                // `fn(A) -> T`)
                if self.ctx.family == Family::Rust {
                    if let Lookup::Found(Decl { ty: Some(written), .. }) = self.find_decl(&name, call) {
                        let head = written.trim().trim_start_matches(['&', ' ']).trim_start_matches("mut ").trim_start_matches("impl ")
                            .trim_start_matches("dyn ").trim_start_matches("Box<dyn ");
                        if ["Fn(", "FnMut(", "FnOnce(", "fn("].iter().any(|p| head.starts_with(p)) && head.matches("->").count() == 1 {
                            let result = head.split_once("->")?.1.split(" + ").next()?.trim();
                            let result = if written.contains("Box<dyn ") { result.strip_suffix('>')? } else { result };
                            return parse_type(result).and_then(|t| self.resolved(t));
                        }
                    }
                }
                // a local bound to a closure: its written result, else the type of its body
                // expression (or of the block's final expression)
                if self.ctx.family == Family::Rust {
                    let closure = match self.find_decl(&name, call) {
                        Lookup::Found(decl) => decl.value.filter(|v| v.kind() == "closure_expression"),
                        _ => None,
                    };
                    if let Some(closure) = closure {
                        if let Some(written) = closure.child_by_field_name("return_type") {
                            return parse_type(text(written, self.src)).and_then(|t| self.resolved(t));
                        }
                        let mut body = closure.child_by_field_name("body")?;
                        if body.kind() == "block" {
                            body = rust_block_value(body, self.src)?;
                        }
                        return self.type_of(body, depth + 1);
                    }
                }
                if self.ctx.family == Family::Rust && matches!(self.find_decl(&name, call), Lookup::Missing) {
                    if let Some((t, _)) = self.rust_glob_variant(&name, call) {
                        return Some(Ty { node: Some(t.id), ..Ty::named(&t.name) });
                    }
                }
                if self.syntax.call_constructs || self.ctx.family == Family::Rust {
                    if let Some(t) = self.constructed(&name) {
                        return Some(Ty { node: Some(t.id), ..Ty::named(&t.name) });
                    }
                }
                if self.ctx.family == Family::Cpp {
                    if self.cpp_name_hidden(&name, call) {
                        return None;
                    }
                    if let Some(function) = self.cpp_free_function(&name, arity, call) {
                        return self.function_result(&function);
                    }
                }
                let function = match self.rust_nested_function(&name, call) {
                    Some(f) => f,
                    None => self.free_function(&name, Some(arity))?,
                };
                if let Some(out) = self.rust_generic_result(&function, call, depth) {
                    return Some(out);
                }
                if self.ctx.family == Family::Go {
                    if let Some(out) = self.go_generic_result(&function, call, depth) {
                        return Some(out);
                    }
                }
                let rt = self.owner_self(parse_type(function.return_type.as_deref()?)?);
                if rt.node.is_some() {
                    return Some(rt);
                }
                if structural(&rt) {
                    return self.placed(rt, &function.place());
                }
                // written in the function's file
                self.placed(rt, &function.place())
            }
            Shape::Method { receiver, name, arity } => {
                // `lib.NewMaker()` returns what the one function of that package returns
                if let Some(directory) = self.go_package(receiver) {
                    let directory = directory?;
                    let none = Vec::new();
                    let all = self.facts.functions.get(&(Family::Go, name.clone())).unwrap_or(&none);
                    let here: Vec<&MethodFact> = all.iter().filter(|m| parent_directory(&m.path) == directory && !m.path.ends_with("_test.go")).collect();
                    if here.is_empty() && arity == 1 {
                        // `lib.T(x)`
                        let written = format!("{}.{name}", text(receiver, self.src));
                        return self.typed_text(&written, &self.here()).filter(|t| t.node.is_some());
                    }
                    let function = self.go_one_of(&here)?;
                    return self.go_generic_result(function, call, depth).or_else(|| self.function_result(function));
                }
                // `cond.then(|| e)` / `cond.then_some(e)` on a syntactically boolean receiver
                if self.ctx.family == Family::Rust && matches!(name.as_str(), "then" | "then_some") && arity == 1 && rust_boolean(receiver, self.src) {
                    let arg = named_children(call.child_by_field_name("arguments")?).into_iter().next()?;
                    let value = if name == "then" {
                        let body = arg.child_by_field_name("body").filter(|_| arg.kind() == "closure_expression")?;
                        if body.kind() == "block" {
                            rust_block_value(body, self.src)?
                        } else {
                            body
                        }
                    } else {
                        arg
                    };
                    let mut ty = self.type_of(value, depth + 1)?;
                    ty.wraps.insert(0, "Option".to_owned());
                    return Some(ty);
                }
                let ty = self.type_of(receiver, depth + 1);
                // `x.and_then(|v| e)` is the type of `e` whatever `x` is (`Option`/`Result`)
                if self.ctx.family == Family::Rust && ty.is_none() && name == "and_then" {
                    return self.rust_combinator(&Ty { wraps: vec!["Option".to_owned()], ..Ty::named("_") }, &name, call, depth)
                        .or_else(|| self.rust_combinator(&Ty { wraps: vec!["Result".to_owned()], ..Ty::named("_") }, &name, call, depth));
                }
                // `x.filter_map(|v| e)` / `find_map` / `flat_map` with `x` untyped: these are iterator
                // adapters (when no repository type declares a method of that name), typed by the closure body alone
                if self.ctx.family == Family::Rust && ty.is_none() && matches!(name.as_str(), "filter_map" | "find_map" | "flat_map")
                    && self.facts.rust_by_name.get(name.as_str()).is_none_or(Vec::is_empty) {
                    return self.rust_combinator(&Self::iterator("_".to_owned(), Some(self.here())), &name, call, depth);
                }
                // `x.map(T::f).unwrap…()` with `x` untyped (an `Option`/`Result`: an iterator has no
                // `unwrap`), when no repository type declares a `map` taking one argument
                if self.ctx.family == Family::Rust && ty.is_none()
                    && matches!(name.as_str(), "unwrap" | "expect" | "unwrap_or_default" | "unwrap_or" | "unwrap_or_else") {
                    let inner = receiver;
                    let field = inner.child_by_field_name("function").filter(|f| inner.kind() == "call_expression" && f.kind() == "field_expression")?;
                    let inner_name = text(field.child_by_field_name("field")?, self.src);
                    let args = named_children(inner.child_by_field_name("arguments")?);
                    let one_argument = |m: &MethodFact| match m.arity {
                        Some(a) => a == 1,
                        // the graph may not list the parameters: read them from the declaration
                        None => self.rust_param_written(m, 0).is_none_or(|_| self.rust_param_written(m, 1).is_none()),
                    };
                    if inner_name == "map" && self.facts.rust_by_name.get("map").is_none_or(|l| !l.iter().any(|(_, _, m)| one_argument(m))) {
                        if let [path] = args[..] {
                            if path.kind() == "scoped_identifier" {
                                return self.rust_named_fn_result(path, call);
                            }
                        }
                    }
                    return None;
                }
                let mut ty = ty?;
                if self.ctx.family == Family::Rust {
                    if let Some(out) = self.rust_combinator(&ty, &name, call, depth) {
                        return Some(out);
                    }
                }
                if self.ctx.family == Family::Rust && ty.wraps.is_empty() && structural(&ty) {
                    // `a.iter().zip(&b)` gives pairs
                    if name == "zip" && arity == 1 && ITERATORS.contains(&ty.name.as_str()) {
                        let other = self.type_of(call_arguments(call)?.into_iter().next()?, depth + 1).filter(|t| t.wraps.is_empty());
                        let part = |t: Option<Ty>| t.and_then(|t| self.portable(&t)).unwrap_or_else(|| "_".to_owned());
                        let pair = format!("({}, {})", part(self.iterate(&ty)), part(other.and_then(|o| self.iterate(&o))));
                        return Some(Self::iterator(pair, Some(self.here())));
                    }
                    return self.structural_call(&ty, &name);
                }
                // one element of a collection (`list.get(i)`, `v.front()`, `m.get(k)`)
                if self.ctx.family != Family::Rust && ty.wraps.is_empty() && structural(&ty) {
                    if !LIB_ONE.contains(&name.as_str()) || ty.name == TUPLE {
                        return None;
                    }
                    let (_, element) = element_texts(&ty)?;
                    let at = ty.at.clone().unwrap_or_else(|| self.here());
                    return self.typed_text(&element, &at);
                }
                if let Some(top) = ty.wraps.first().cloned() {
                    // `opt.get_or_insert_with(…)` is the content; `opt.iter()` iterates it
                    if top == "Option" && self.ctx.family == Family::Rust {
                        if matches!(name.as_str(), "get_or_insert_with" | "get_or_insert" | "insert" | "get_or_insert_default") {
                            ty.wraps.remove(0);
                            return Some(ty);
                        }
                        if matches!(name.as_str(), "iter" | "iter_mut" | "into_iter") && arity == 0 {
                            ty.wraps.remove(0);
                            let (item, at) = self.ty_text(&ty)?;
                            return Some(Self::iterator(item, at));
                        }
                    }
                    if top == "Result" && name == "ok" && arity == 0 && self.ctx.family == Family::Rust {
                        ty.wraps[0] = "Option".to_owned();
                        return Some(ty);
                    }
                    // adapters that keep the content of an `Option` / a `Result`
                    if self.ctx.family == Family::Rust {
                        if matches!(top.as_str(), "Result" | "LockResult" | "TryLockResult") && matches!(name.as_str(), "map_err" | "inspect" | "inspect_err" | "or_else" | "or") {
                            return Some(ty);
                        }
                        if top == "Option" && matches!(name.as_str(), "filter" | "take" | "or" | "or_else" | "xor" | "inspect") {
                            return Some(ty);
                        }
                        if top == "Option" && matches!(name.as_str(), "ok_or" | "ok_or_else") {
                            ty.wraps[0] = "Result".to_owned();
                            return Some(ty);
                        }
                    }
                    if OPTIONAL.contains(&top.as_str()) && UNWRAP.contains(&name.as_str()) {
                        ty.wraps.remove(0);
                        return Some(ty);
                    }
                    // `get_or_init` is the content, `get` an `Option` of it
                    if matches!(top.as_str(), "OnceLock" | "OnceCell") {
                        return match name.as_str() {
                            "get_or_init" => {
                                ty.wraps.remove(0);
                                Some(ty)
                            }
                            "get" | "get_mut" => {
                                ty.wraps[0] = "Option".to_owned();
                                Some(ty)
                            }
                            _ => None,
                        };
                    }
                    // the content a cell or a lock gives by value
                    if self.ctx.family == Family::Rust {
                        match (top.as_str(), name.as_str()) {
                            ("Cell", "get" | "take" | "replace" | "into_inner" | "get_mut") | ("RefCell", "take" | "replace" | "into_inner") => {
                                ty.wraps.remove(0);
                                return Some(ty);
                            }
                            ("Mutex" | "RwLock", "into_inner") => {
                                ty.wraps[0] = "LockResult".to_owned();
                                return Some(ty);
                            }
                            ("Option", "cloned" | "copied" | "replace") => return Some(ty),
                            ("Option", "flatten") if ty.wraps.get(1).is_some_and(|w| w == "Option") => {
                                ty.wraps.remove(0);
                                return Some(ty);
                            }
                            _ => {}
                        }
                    }
                    if LOCKS.contains(&top.as_str()) && LOCK_ACCESS.contains(&name.as_str()) {
                        ty.wraps.remove(0);
                        if matches!(top.as_str(), "Mutex" | "RwLock") && !name.starts_with("blocking") {
                            ty.wraps.insert(0, "LockResult".to_owned());
                        }
                        return Some(ty);
                    }
                    if top == "LockResult" {
                        // an async lock guard derefs to its content
                        ty.wraps.remove(0);
                    } else if KEEP.contains(&name.as_str()) {
                        return Some(ty);
                    } else {
                        return None;
                    }
                }
                // RS-02: `x.clone()` on an `Rc<A>` is the handle's, whatever `A` declares
                if self.ctx.family == Family::Rust && ty.handle.0.is_some() && !ty.is_static && HANDLE_METHODS.contains(&name.as_str()) {
                    return KEEP.contains(&name.as_str()).then_some(ty);
                }
                let t = self.resolve_type(&ty)?;
                if let Some(method) = self.returning_call(&t, &name, Some(arity), ty.is_static, call) {
                    // a result that is a type parameter of the receiver's type is the
                    // receiver's written argument (`Registry<Arc<S>>::get(…) -> Result<T, E>` → `Result<Arc<S>, E>`)
                    // (L13: also of a Go type with one parameter, which its methods must name alike)
                    let generic = match self.ctx.family {
                        Family::Rust => !ty.args.is_empty(),
                        Family::Go => ty.args.len() == 1,
                        _ => false,
                    };
                    if generic {
                        if let Some(rt) = method.return_type.as_deref().and_then(parse_type) {
                            let params = self.type_params(self.ctx.family, &t);
                            if let Some(i) = params.iter().position(|p| *p == rt.name).filter(|_| rt.args.is_empty() && params.len() == ty.args.len()) {
                                let at = ty.at.clone().unwrap_or_else(|| self.here());
                                let mut inner = self.typed_text(&ty.args[i], &at)?;
                                let mut wraps = rt.wraps.clone();
                                wraps.append(&mut inner.wraps);
                                inner.wraps = wraps;
                                return Some(inner);
                            }
                        }
                    }
                    if let Some(out) = self.rust_generic_result(&method, call, depth) {
                        return Some(out);
                    }
                    if self.ctx.family == Family::Go && !ty.args.is_empty() {
                        if let Some(out) = self.go_instance_result(&method, &ty) {
                            return Some(out);
                        }
                    }
                    // `Values<String, V>` of a `Table<Recipe>`
                    if self.ctx.family == Family::Rust && !ty.args.is_empty() {
                        if let Some(out) = self.rust_instance_result(&method, &t, &ty) {
                            return Some(out);
                        }
                    }
                    return self.returned(&method, &t);
                }
                // a method of the target of the type's `Deref`
                if self.ctx.family == Family::Rust && !ty.is_static && !HANDLE_METHODS.contains(&name.as_str()) {
                    if let Some(target) = self.rust_deref(&t) {
                        if let Some(method) = self.returning_call(&target, &name, Some(arity), false, call) {
                            return self.returned(&method, &target);
                        }
                    }
                }
                // an adapter of `Iterator` on a type of the repository that implements it
                if self.ctx.family == Family::Rust && !ty.is_static {
                    if let Some(iterator) = self.rust_iterator(&ty, "next") {
                        return self.rust_combinator(&iterator, &name, call, depth).or_else(|| self.structural_call(&iterator, &name));
                    }
                }
                KEEP.contains(&name.as_str()).then_some(ty)
            }
        }
    }

    pub(super) fn returned(&self, method: &MethodFact, owner: &TypeFact) -> Option<Ty> {
        // `-> &Self::Target`, `-> Option<Self::Item>`
        let written = method.return_type.as_deref()?;
        let associated = (self.ctx.family == Family::Rust && written.contains("Self::")).then(|| self.rust_associated_type(method, written));
        let rt = parse_type(match &associated {
            Some(found) => found.as_deref()?,
            None => written,
        })?;
        let rt = self.with_self(rt, owner);
        if rt.node.is_some() {
            return Some(rt);
        }
        if structural(&rt) {
            return self.placed(rt, &method.place());
        }
        // the return type is written in the method's file
        self.placed(rt, &method.place())
    }

    /// the type parameter names of a Rust struct/enum, as declared (`struct R<T: X>` → `T`).
    /// The type parameters a type declares (`struct S<T, U>`), by name.
    pub(super) fn type_params(&self, f: Family, t: &TypeFact) -> Vec<String> {
        let mut cache = self.decl_files.borrow_mut();
        if !cache.files.contains_key(&t.path) {
            if cache.order.len() >= CACHE_FILES {
                let old = cache.order.remove(0);
                cache.files.remove(&old);
            }
            cache.order.push(t.path.clone());
            let parsed = parse(f, &t.path);
            cache.files.insert(t.path.clone(), parsed);
        }
        let Some(Some(source)) = cache.files.get(&t.path) else { return Vec::new() };
        let Some(item) = class_at(f, source.tree.root_node(), &source.bytes, t) else { return Vec::new() };
        let Some(list) = item.child_by_field_name("type_parameters") else { return Vec::new() };
        named_children(list).into_iter().filter_map(|p| match p.kind() {
            "type_identifier" => Some(text(p, &source.bytes).to_owned()),
            "constrained_type_parameter" | "optional_type_parameter" | "type_parameter" | "type_parameter_declaration" => {
                p.child_by_field_name("left").or_else(|| p.child_by_field_name("name")).or_else(|| named_children(p).into_iter().next())
                    .filter(|n| matches!(n.kind(), "type_identifier" | "identifier")).map(|n| text(n, &source.bytes).to_owned())
            }
            "lifetime" | "lifetime_parameter" => None,
            _ => None,
        }).collect()
    }

    /// a type as text readable anywhere: repository types by node, wrappers around them.
    pub(super) fn portable(&self, ty: &Ty) -> Option<String> {
        let inner = if let Some(node) = ty.node {
            format!("#node:{node}:{}", ty.name)
        } else if structural(ty) {
            let at = ty.at.clone().unwrap_or_else(|| self.here());
            let args: Vec<String> = ty.args.iter().map(|a| match self.typed_text(a, &at) {
                Some(t) if t.node.is_some() || !t.wraps.is_empty() => self.portable(&t).unwrap_or_else(|| a.clone()),
                _ => a.clone(),
            }).collect();
            if ty.name == TUPLE { format!("({})", args.join(", ")) } else if args.is_empty() { ty.name.clone() } else { format!("{}<{}>", ty.name, args.join(", ")) }
        } else {
            return None;
        };
        Some(ty.wraps.iter().rev().fold(inner, |acc, w| format!("{w}<{acc}>")))
    }

    /// `T(…)` constructs the repository type `T` when no function named `T` is visible.
    pub(super) fn constructed(&self, name: &str) -> Option<TypeFact> {
        if !name.chars().next()?.is_uppercase() {
            return None;
        }
        if self.facts.functions.get(&(self.ctx.family, name.to_owned())).is_some_and(|list| !list.is_empty()) {
            return None;
        }
        self.resolve_type(&Ty::named(name))
    }

    pub(super) fn free_function(&self, name: &str, arity: Option<usize>) -> Option<MethodFact> {
        if self.ctx.family == Family::Rust {
            if let Some(id) = self.rust_path_function(name) {
                return self.facts.rust_function(id).cloned();
            }
        }
        let all = self.facts.functions.get(&(self.ctx.family, name.to_owned()))?;
        let defs: Vec<&MethodFact> = all.iter().filter(|m| !m.is_signature).collect();
        let pick = |list: Vec<&MethodFact>| -> Option<MethodFact> {
            let list: Vec<&MethodFact> = if list.len() > 1 && self.syntax.overloads {
                list.into_iter().filter(|m| arity.is_none() || m.arity == arity).collect()
            } else { list };
            (list.len() == 1).then(|| list[0].clone())
        };
        // a Go name without a package is one of the file's own package; definitions for several systems
        // type the value when they return the same
        if self.ctx.family == Family::Go && !self.facts.go_imports.get(&self.ctx.path).is_none_or(|i| i.contains_key(".")) {
            let here: Vec<&MethodFact> = defs.into_iter().filter(|m| self.facts.go_visible(&m.path, &self.ctx.path)).collect();
            let first = here.first()?;
            return here.iter().all(|m| m.return_type == first.return_type).then(|| (*first).clone());
        }
        let same_file: Vec<&MethodFact> = defs.iter().copied().filter(|m| m.path == self.ctx.path).collect();
        if !same_file.is_empty() {
            return pick(same_file);
        }
        if !self.ctx.crate_root.is_empty() {
            let same_crate: Vec<&MethodFact> = defs.iter().copied().filter(|m| m.crate_root == self.ctx.crate_root).collect();
            if !same_crate.is_empty() {
                return pick(same_crate);
            }
            return None;
        }
        pick(defs)
    }

    /// The type a free function returns, written in its file.
    pub(super) fn function_result(&self, function: &MethodFact) -> Option<Ty> {
        let rt = parse_type(function.return_type.as_deref()?)?;
        // R2-CPP-08: `template <class A> A mk(int)` does not return a class named `A`
        if self.facts.cpp_function_parameters.get(&function.id).is_some_and(|all| all.contains(&rt.name)) {
            return None;
        }
        if structural(&rt) {
            return self.placed(rt, &function.place());
        }
        self.placed(rt, &function.place())
    }

    pub(super) fn here(&self) -> (String, String) {
        place(&self.ctx.path, &self.ctx.crate_root, &self.scope)
    }

    /// A type text written at `at`: structural types keep their arguments with that place, repository types are
    /// resolved there.
    pub(super) fn typed_text(&self, text: &str, at: &(String, String)) -> Option<Ty> {
        // an item computed from a closure body carries its node (`#node:<id>:<name>`)
        if let Some(rest) = text.trim().strip_prefix("#node:") {
            let (id, name) = rest.split_once(':')?;
            return Some(Ty { node: Some(id.parse().ok()?), ..Ty::named(name) });
        }
        let ty = self.owner_self(parse_type(text)?);
        self.placed(ty, at)
    }

    pub(super) fn placed(&self, mut ty: Ty, at: &(String, String)) -> Option<Ty> {
        if ty.node.is_some() {
            return Some(ty);
        }
        if structural(&ty) {
            // a class of the repository with the name of a library collection (`Stack<T>`, `List[T]`), where it is visible
            if ty.name.starts_with(|c: char| c.is_alphabetic()) && self.facts.types.contains_key(&(self.ctx.family, ty.name.clone())) {
                if let Some(t) = self.resolve_type_at(&ty, &at.0, &at.1) {
                    ty.at.get_or_insert_with(|| at.clone());
                    return Some(Ty { node: Some(t.id), name: t.name.clone(), ..ty });
                }
            }
            ty.at.get_or_insert_with(|| at.clone());
            return Some(ty);
        }
        match self.resolve_type_at(&ty, &at.0, &at.1) {
            Some(t) => Some(Ty { node: Some(t.id), name: t.name.clone(), ..ty }),
            None => {
                // (aliases of each other, each under its own `cfg`, name no type)
                let depth = self.memo.borrow().alias_depth;
                if depth >= 16 {
                    return None;
                }
                self.memo.borrow_mut().alias_depth = depth + 1;
                let out = self.rust_alias(&ty, at);
                self.memo.borrow_mut().alias_depth = depth;
                out.or_else(|| self.rust_std_iterator(&ty, at)).or_else(|| self.go_local_definition(&ty, at))
            }
        }
    }

    /// A file parsed through the declaration cache.
    pub(super) fn with_parsed<R>(&self, path: &str, f: impl FnOnce(Node, &[u8]) -> Option<R>) -> Option<R> {
        let mut cache = self.decl_files.borrow_mut();
        if !cache.files.contains_key(path) {
            if cache.order.len() >= CACHE_FILES {
                let old = cache.order.remove(0);
                cache.files.remove(&old);
            }
            cache.order.push(path.to_owned());
            // (a declaration is in a file of the caller's language)
            let family = self.ctx.family;
            let parsed = parse(family, path);
            cache.files.insert(path.to_owned(), parsed);
        }
        let source = cache.files.get(path)?.as_ref()?;
        f(source.tree.root_node(), &source.bytes)
    }

    /// The written item type of an iterable: iterator `Item`, sequence element, map `(K, V)`.
    pub(super) fn item_text(ty: &Ty) -> Option<String> {
        let name = ty.name.as_str();
        if ITERATORS.contains(&name) {
            return ty.args.iter().find_map(|a| a.strip_prefix("Item").map(str::trim)).and_then(|a| a.strip_prefix('=')).map(|a| a.trim().to_owned());
        }
        if SEQUENCES.contains(&name) {
            return ty.args.last().cloned();
        }
        if MAPS.contains(&name) && ty.args.len() >= 2 {
            return Some(format!("({}, {})", ty.args[0], ty.args[1]));
        }
        None
    }

    /// the written form of a typed value, to be an iterator item: a repository type by its
    /// node, a structural type by its text (with the file its arguments are written in); None when wrapped.
    pub(super) fn ty_text(&self, ty: &Ty) -> Option<(String, Option<(String, String)>)> {
        if !ty.wraps.is_empty() {
            return None;
        }
        if let Some(node) = ty.node {
            return Some((format!("#node:{node}:{}", ty.name), None));
        }
        if !structural(ty) || ty.name == TUPLE {
            return None;
        }
        let text = if ty.args.is_empty() { ty.name.clone() } else { format!("{}<{}>", ty.name, ty.args.join(", ")) };
        Some((text, Some(ty.at.clone().unwrap_or_else(|| self.here()))))
    }

    pub(super) fn iterator(item: String, at: Option<(String, String)>) -> Ty {
        Ty { args: vec![format!("Item = {item}")], at, ..Ty::named("Iterator") }
    }

    /// The item an iterable yields (`for x in it`, adapter closures).
    pub(super) fn iterate(&self, ty: &Ty) -> Option<Ty> {
        if !ty.wraps.is_empty() {
            return None;
        }
        if ty.node.is_some() {
            let known = self.rust_iterator(ty, "next").or_else(|| self.rust_iterator(ty, "into_iter"))?;
            return self.typed_text(&Self::item_text(&known)?, known.at.as_ref()?);
        }
        let at = ty.at.clone().unwrap_or_else(|| self.here());
        self.typed_text(&Self::item_text(ty)?, &at)
    }

    /// Iterator and collection methods on a structural receiver.
    pub(super) fn structural_call(&self, ty: &Ty, method: &str) -> Option<Ty> {
        let at = ty.at.clone().unwrap_or_else(|| self.here());
        let name = ty.name.as_str();
        let one = |text: String| -> Option<Ty> {
            let mut item = self.typed_text(&text, &at)?;
            item.wraps.insert(0, "Option".to_owned());
            Some(item)
        };
        // inserting through an entry yields the value; `and_modify` keeps the entry
        if name == MAP_ENTRY {
            return match method {
                "or_default" | "or_insert" | "or_insert_with" | "or_insert_with_key" => self.typed_text(ty.args.get(1)?, &at),
                "and_modify" => Some(ty.clone()),
                _ => None,
            };
        }
        // a lookup guard derefs to the value; entries of an iteration are no tuples
        if name == "DashMap" {
            return match method {
                "get" | "get_mut" => one(ty.args.get(1)?.clone()),
                "iter" | "iter_mut" => Some(Self::iterator(format!("{DASH_REF}<{}, {}>", ty.args.first()?, ty.args.get(1)?), Some(at))),
                "into_iter" => Some(Self::iterator(format!("({}, {})", ty.args.first()?, ty.args.get(1)?), Some(at))),
                _ => None,
            };
        }
        if name == DASH_REF {
            return match method {
                "key" => self.typed_text(ty.args.first()?, &at),
                "value" | "value_mut" => self.typed_text(ty.args.get(1)?, &at),
                _ => None,
            };
        }
        if SEQUENCES.contains(&name) || MAPS.contains(&name) {
            let is_map = MAPS.contains(&name);
            return match method {
                "iter" | "iter_mut" | "into_iter" | "drain" => Some(Self::iterator(Self::item_text(ty)?, Some(at))),
                "keys" | "into_keys" if is_map => Some(Self::iterator(ty.args.first()?.clone(), Some(at))),
                "values" | "values_mut" | "into_values" if is_map => Some(Self::iterator(ty.args.get(1)?.clone(), Some(at))),
                "get" | "get_mut" if is_map => one(ty.args.get(1)?.clone()),
                "entry" if is_map && ty.args.len() == 2 => Some(Ty { args: ty.args.clone(), at: Some(at), ..Ty::named(MAP_ENTRY) }),
                "first" | "last" | "get" | "get_mut" | "pop" | "front" | "back" | "first_mut" | "last_mut" | "pop_front" | "pop_back" if !is_map => one(ty.args.last()?.clone()),
                // a heap's elements as a vector
                "into_vec" | "into_sorted_vec" if name == "BinaryHeap" => Some(Ty { name: "Vec".to_owned(), at: Some(at), ..ty.clone() }),
                _ => None,
            };
        }
        if ITERATORS.contains(&name) {
            let item = Self::item_text(ty)?;
            if KEEP_ITEM.contains(&method) {
                return Some(ty.clone());
            }
            if method == "enumerate" {
                return Some(Self::iterator(format!("(usize, {item})"), Some(at)));
            }
            // `flatten` over items that are sequences iterates their elements
            if method == "flatten" {
                let mut inner = parse_type(&item)?;
                // (of `Option`s, their contents)
                if inner.wraps.len() == 1 && matches!(inner.wraps[0].as_str(), "Option" | "Result") {
                    inner.wraps.clear();
                    let content = if inner.node.is_some() { inner } else { self.placed(inner, &at)? };
                    return Some(Self::iterator(self.portable(&content)?, Some(at)));
                }
                if !inner.wraps.is_empty() {
                    return None;
                }
                return Some(Self::iterator(Self::item_text(&inner)?, Some(at)));
            }
            if ONE_ITEM.contains(&method) {
                return one(item);
            }
        }
        None
    }

    /// The type a name gets in a pattern matched against `item`: `Some(Some(ty))` typed, `Some(None)` bound but
    /// untyped, `None` not bound here.
    pub(super) fn bind_pattern(&self, pat: Node, name: &str, item: Option<Ty>) -> Option<Option<Ty>> {
        let src = self.src;
        match pat.kind() {
            "identifier" => (text(pat, src) == name).then_some(item),
            "mut_pattern" | "ref_pattern" | "reference_pattern" => self.bind_pattern(*named_children(pat).last()?, name, item),
            "tuple_pattern" => {
                let at = item.as_ref().and_then(|t| t.at.clone()).unwrap_or_else(|| self.here());
                // `_` is an anonymous node: positions count every element, punctuation excluded
                let mut cursor = pat.walk();
                let parts: Vec<Node> = pat.children(&mut cursor).filter(|c| !matches!(c.kind(), "(" | ")" | ",")).collect();
                for (i, part) in parts.into_iter().enumerate() {
                    let component = item.as_ref().filter(|t| t.name == TUPLE && t.wraps.is_empty())
                        .and_then(|t| t.args.get(i)).and_then(|text| self.typed_text(text, &at));
                    if let Some(found) = self.bind_pattern(part, name, component) {
                        return Some(found);
                    }
                }
                None
            }
            // `Some(p)` against an `Option`, `Ok(p)` against a `Result`: `p` against the content
            "tuple_struct_pattern" => {
                let head = text(pat.child_by_field_name("type")?, src);
                let parts: Vec<Node> = named_children(pat).into_iter().filter(|c| Some(c.id()) != pat.child_by_field_name("type").map(|t| t.id())).collect();
                // a tuple struct or a variant, by the path written or by the matched value
                if !matches!(head, "Some" | "Ok" | "Err" | "None") {
                    if let Some(found) = self.rust_bind_tuple(head, pat, name, item.as_ref()) {
                        return found;
                    }
                }
                // `E::V(a, b)` / `V(a, b)` against the repository enum `E`
                if let Some(enum_ty) = item.as_ref().filter(|t| t.wraps.is_empty() && !matches!(head, "Some" | "Ok" | "Err" | "None")) {
                    if let Some(e) = self.resolve_type(enum_ty) {
                        let variant = head.rsplit("::").next().unwrap_or(head).trim();
                        let owner_ok = head.rsplit_once("::").is_none_or(|(o, _)| o.rsplit("::").next().is_some_and(|o| o.trim() == e.name || o.trim() == "Self"));
                        if let (true, Some(fields)) = (owner_ok, self.rust_variant_fields(&e, variant)) {
                            if fields.len() == parts.len() {
                                let at = e.place();
                                for (part, written) in parts.iter().zip(fields) {
                                    if let Some(found) = self.bind_pattern(*part, name, self.typed_text(&written, &at)) {
                                        return Some(found);
                                    }
                                }
                                return None;
                            }
                        }
                    }
                }
                let [inner] = parts[..] else { return identifiers(pat, src).iter().any(|b| b == name).then_some(None) };
                let content = item.filter(|t| match (head, t.wraps.first().map(String::as_str)) {
                    // `Ok(guard)` of a lock access
                    ("Some", Some("Option")) | ("Ok", Some("Result" | "LockResult" | "TryLockResult")) => true,
                    _ => false,
                }).map(|mut t| { t.wraps.remove(0); t });
                self.bind_pattern(inner, name, content)
            }
            "struct_pattern" => self.rust_bind_fields(pat, name, item),
            "or_pattern" => self.rust_bind_either(pat, name, item),
            "slice_pattern" => self.rust_bind_slice(pat, name, item),
            "captured_pattern" => {
                let parts = named_children(pat);
                let whole = parts.first().filter(|p| p.kind() == "identifier" && text(**p, src) == name);
                match whole {
                    Some(_) => Some(item),
                    None => self.bind_pattern(*parts.last()?, name, item),
                }
            }
            _ => identifiers(pat, src).iter().any(|b| b == name).then_some(None),
        }
    }

    /// the package an identifier names: its directory, or None for one of another module. Not a
    /// package at all when a declaration hides the name.
    pub(super) fn go_package(&self, receiver: Node) -> Option<Option<String>> {
        if self.ctx.family != Family::Go || receiver.kind() != "identifier" {
            return None;
        }
        let name = text(receiver, self.src);
        let package = self.facts.go_imports.get(&self.ctx.path)?.get(name)?;
        matches!(self.find_decl(name, receiver), Lookup::Missing).then(|| package.clone())
    }

    /// a package-level `var` declared once in the other files of the caller's directory: its
    /// written type, or the type of its composite literal (`var x = &T{…}`), with the file it is written in.
    pub(super) fn go_package_var(&self, name: &str) -> Option<(String, String)> {
        self.go_package_var_in(std::path::Path::new(&self.ctx.path).parent()?.to_string_lossy().to_string(), name)
    }

    pub(super) fn go_package_var_in(&self, dir: String, name: &str) -> Option<(String, String)> {
        let key = (dir.clone(), name.to_owned());
        if let Some(known) = self.decl_files.borrow().go_vars.get(&key) {
            return known.clone();
        }
        let mut found: Vec<(String, String)> = Vec::new();
        let mut files: Vec<String> = std::fs::read_dir(&dir).ok()?.flatten()
            .map(|e| e.path().to_string_lossy().to_string())
            .filter(|p| p.ends_with(".go") && *p != self.ctx.path).collect();
        files.sort();
        let mut cache = self.decl_files.borrow_mut();
        for path in files {
            if !cache.files.contains_key(&path) {
                if cache.order.len() >= CACHE_FILES {
                    let old = cache.order.remove(0);
                    cache.files.remove(&old);
                }
                cache.order.push(path.clone());
                let parsed = parse(Family::Go, &path);
                cache.files.insert(path.clone(), parsed);
            }
            let Some(Some(source)) = cache.files.get(&path) else { continue };
            let src = &source.bytes[..];
            for stmt in named_children(source.tree.root_node()).into_iter().filter(|s| matches!(s.kind(), "var_declaration" | "const_declaration")) {
                for d in decls(Family::Go, stmt, src).into_iter().filter(|d| d.name == name) {
                    let value = d.value.map(|v| if v.kind() == "unary_expression" { named_children(v).into_iter().next().unwrap_or(v) } else { v });
                    let written = d.ty.clone().or_else(|| value.filter(|v| v.kind() == "composite_literal")
                        .and_then(|v| v.child_by_field_name("type")).map(|t| text(t, src).to_owned()));
                    // `var Flag = New()`: what the function of the package returns
                    let called = d.value.filter(|v| written.is_none() && v.kind() == "call_expression").and_then(|v| v.child_by_field_name("function"))
                        .filter(|f| f.kind() == "identifier").map(|f| text(f, src).to_owned());
                    if let Some(called) = called {
                        let all: Vec<&MethodFact> = self.facts.functions.get(&(Family::Go, called)).into_iter().flatten()
                            .filter(|m| self.facts.go_visible(&m.path, &path)).collect();
                        if let [one] = all[..] {
                            found.push((one.return_type.clone().unwrap_or_default(), one.path.clone()));
                            continue;
                        }
                    }
                    found.push((written.unwrap_or_default(), path.clone()));
                }
            }
        }
        let result = (found.len() == 1 && !found[0].0.is_empty()).then(|| found.remove(0));
        cache.go_vars.insert(key, result.clone());
        result
    }

    /// the variable of a for-each loop outside Rust: its written type, or the element (Go: index
    /// or key, element or value) of the iterated collection.
    pub(super) fn loop_variable(&self, lp: Node, pattern: Node, name: &str) -> Option<Ty> {
        let src = self.src;
        let f = self.ctx.family;
        let written = |ty: Option<Node>| -> Option<Option<Ty>> {
            let ty = ty?;
            let t = text(ty, src).trim();
            if matches!(t, "auto" | "var" | "val" | "const auto" | "auto&" | "auto &" | "const auto&" | "const auto &" | "auto&&" | "auto &&" | "auto*" | "const auto*") {
                return None;
            }
            Some(parse_type(t).and_then(|t| self.resolved(t)))
        };
        let simple = |n: Node| text(n, src) == name && n.kind() == "identifier";
        match (f, lp.kind()) {
            // `for v := range c` of a channel yields its elements
            (Family::Go, "range_clause") => {
                let names = named_children(pattern);
                let pos = names.iter().position(|n| text(*n, src) == name)?;
                // a named type is ranged over as its underlying type
                let base = self.go_underlying(self.type_of(lp.child_by_field_name("right")?, 2)?);
                let at = base.at.clone().unwrap_or_else(|| self.here());
                if base.name == "chan" || base.qualifier.starts_with("iter.Seq") {
                    return self.typed_text(base.args.get(pos)?, &at);
                }
                let (key, element) = element_texts(&base)?;
                match (pos, key) {
                    (1, _) => self.typed_text(&element, &at),
                    (0, Some(key)) => self.typed_text(&key, &at),
                    _ => None,
                }
            }
            (Family::Cpp, "for_range_loop") => {
                if !named_children(pattern).into_iter().chain(std::iter::once(pattern)).any(|n| simple(n)) && identifiers(pattern, src).len() != 1 {
                    return None;
                }
                if let Some(ty) = written(lp.child_by_field_name("type")) {
                    return ty;
                }
                // a map yields `pair<K, V>` (`kvp.first`, `kvp.second`)
                let base = self.type_of(lp.child_by_field_name("right")?, 2)?;
                let (key, element) = element_texts(&base)?;
                let at = base.at.clone().unwrap_or_else(|| self.here());
                match key {
                    None => self.typed_text(&element, &at),
                    Some(key) => Some(Ty { args: vec![key, element], at: Some(at), ..Ty::named("pair") }),
                }
            }
            _ => None,
        }
    }

    /// the first parameter of a closure passed to an item adapter (`it.find(|(_, n)| …)`).
    pub(super) fn closure_item(&self, closure: Node, name: &str) -> Option<Ty> {
        let args = closure.parent().filter(|a| a.kind() == "arguments")?;
        let call = args.parent().filter(|c| c.kind() == "call_expression")?;
        let function = call.child_by_field_name("function").filter(|f| f.kind() == "field_expression")?;
        let method = text(function.child_by_field_name("field")?, self.src);
        // (`opt.map_or(default, |x| …)`, `it.fold(init, |acc, x| …)` take the closure after a value)
        let position = usize::from(matches!(method, "map_or" | "map_or_else" | "fold" | "try_fold"));
        if named_children(args).get(position).map(|c| c.id()) != Some(closure.id()) {
            return None;
        }
        let option_method = matches!(method, "map" | "and_then" | "filter" | "is_some_and" | "is_none_or" | "is_ok_and" | "map_or" | "map_or_else" | "inspect" | "take_if");
        let compares = matches!(method, "sort_by" | "sort_unstable_by" | "dedup_by" | "is_sorted_by");
        if !ITEM_CLOSURES.contains(&method) && !option_method && !compares {
            return None;
        }
        let receiver = self.type_of(function.child_by_field_name("value")?, 2)?;
        // `opt.map(|x| …)`, `res.and_then(|x| …)`: the content of the `Option`/`Result`
        if matches!(receiver.wraps.first().map(String::as_str), Some("Option" | "Result" | "LockResult" | "TryLockResult"))
            && matches!(method, "map" | "and_then" | "filter" | "is_some_and" | "is_none_or" | "is_ok_and" | "map_or" | "map_or_else" | "inspect" | "take_if") {
            let mut inner = receiver.clone();
            inner.wraps.remove(0);
            let first = named_children(closure.child_by_field_name("parameters")?).into_iter().next()?;
            let pattern = if first.kind() == "parameter" {
                if first.child_by_field_name("type").is_some() {
                    return None;
                }
                first.child_by_field_name("pattern")?
            } else {
                first
            };
            return self.bind_pattern(pattern, name, Some(inner)).flatten();
        }
        // `v.sort_by(|a, b| …)` and the like compare two elements: each parameter is one
        if SEQUENCES.contains(&receiver.name.as_str()) && receiver.wraps.is_empty()
            && matches!(method, "sort_by" | "sort_unstable_by" | "dedup_by" | "is_sorted_by") {
            let item = self.iterate(&receiver)?;
            let params = named_children(closure.child_by_field_name("parameters")?);
            for p in params {
                let pattern = if p.kind() == "parameter" {
                    if p.child_by_field_name("type").is_some() {
                        return None;
                    }
                    p.child_by_field_name("pattern")?
                } else {
                    p
                };
                if let Some(found) = self.bind_pattern(pattern, name, Some(item.clone())) {
                    return found;
                }
            }
            return None;
        }
        let receiver = match receiver.node {
            Some(_) if receiver.wraps.is_empty() => self.rust_iterator(&receiver, "next").unwrap_or(receiver),
            _ => receiver,
        };
        if matches!(method, "fold" | "try_fold") {
            let item = self.iterate(&receiver).filter(|_| ITERATORS.contains(&receiver.name.as_str()))?;
            let second = named_children(closure.child_by_field_name("parameters")?).into_iter().nth(1).filter(|p| p.kind() != "parameter")?;
            return self.bind_pattern(second, name, Some(item)).flatten();
        }
        let item = match receiver.name.as_str() {
            n if ITERATORS.contains(&n) => self.iterate(&receiver),
            n if SEQUENCES.contains(&n) && matches!(method, "retain" | "sort_by_key") => self.iterate(&receiver),
            _ => None,
        }?;
        let first = named_children(closure.child_by_field_name("parameters")?).into_iter().next()?;
        let pattern = if first.kind() == "parameter" {
            if first.child_by_field_name("type").is_some() {
                return None;
            }
            first.child_by_field_name("pattern")?
        } else {
            first
        };
        self.bind_pattern(pattern, name, Some(item)).flatten()
    }

    /// a closure parameter typed by the `Fn*` type of the callee's parameter that receives
    /// the closure (`fn cx(&mut self, f: impl FnOnce(&mut Ctx))`, `fn cy<F: FnOnce(&mut Ctx)>(f: F)`).
    pub(super) fn closure_callee_arg(&self, closure: Node, name: &str) -> Option<Ty> {
        // `&mut |p, …| …` passed where `&mut dyn FnMut(…)` is expected
        let mut arg = closure;
        while let Some(p) = arg.parent().filter(|p| p.kind() == "reference_expression") {
            arg = p;
        }
        let args = arg.parent().filter(|a| a.kind() == "arguments")?;
        let i = named_children(args).iter().position(|c| c.id() == arg.id())?;
        let call = args.parent().filter(|c| c.kind() == "call_expression")?;
        let params = named_children(closure.child_by_field_name("parameters")?);
        let j = params.iter().position(|p| identifiers(*p, self.src).iter().any(|b| b == name))?;
        let param = params[j];
        if param.kind() == "parameter" && param.child_by_field_name("type").is_some() {
            return None;
        }
        // `v.push(Box::new(|x| …))` with `v: Vec<Box<dyn Fn(T, …)>>` (or an alias of it)
        if arg.id() == closure.id() && i == 0 && call.child_by_field_name("function").is_some_and(|f| text(f, self.src).replace(' ', "").ends_with("Box::new")) {
            let pattern = if param.kind() == "parameter" { param.child_by_field_name("pattern")? } else { param };
            return self.boxed_fn_param(call, j).and_then(|typed| self.bind_pattern(pattern, name, Some(typed)).flatten());
        }
        let mut owner_t: Option<TypeFact> = None;
        let callee = match shape(Family::Rust, call, self.src)? {
            Shape::Method { receiver, name: method, arity } => {
                let ty = self.type_of(receiver, 2)?;
                if !ty.wraps.is_empty() {
                    return None;
                }
                let t = self.resolve_type(&ty)?;
                let m = self.lookup(&t, &method, Some(arity), ty.is_static)?;
                owner_t = Some(t);
                m
            }
            Shape::Free { name: function, arity } => self.free_function(&function, Some(arity))?,
            _ => return None,
        };
        let written = self.fn_param_args(&callee, i)?.into_iter().nth(j)?;
        let mut written = written.trim();
        loop {
            let before = written;
            written = written.trim_start_matches('&').trim_start();
            if written.starts_with('\'') {
                written = written.split_once(' ').map(|(_, r)| r).unwrap_or("").trim_start();
            }
            written = written.strip_prefix("mut ").unwrap_or(written).trim_start();
            if written == before {
                break;
            }
        }
        let ty = parse_type(written)?;
        if !ty.wraps.is_empty() {
            return None;
        }
        // `FnMut(&mut Self, …)` of a method: the receiver's type
        let t = if ty.is_self { owner_t? } else { self.resolve_type_in(&ty, &callee.place())? };
        let typed = Ty { node: Some(t.id), name: t.name.clone(), is_self: false, ..ty };
        let pattern = if param.kind() == "parameter" { param.child_by_field_name("pattern")? } else { param };
        self.bind_pattern(pattern, name, Some(typed)).flatten()
    }

    /// the type of the `j`-th parameter of the closure boxed by `boxed` (a `Box::new(…)` call)
    /// pushed into a sequence whose element is written `Box<dyn Fn(…)>`, directly or through a type alias of the
    /// file where the sequence type is written.
    pub(super) fn boxed_fn_param(&self, boxed: Node, j: usize) -> Option<Ty> {
        let args = boxed.parent().filter(|a| a.kind() == "arguments")?;
        if named_children(args).len() != 1 {
            return None;
        }
        let push = args.parent().filter(|c| c.kind() == "call_expression")?;
        let Shape::Method { receiver, name, arity: 1 } = shape(Family::Rust, push, self.src)? else { return None };
        if !matches!(name.as_str(), "push" | "push_back" | "push_front") {
            return None;
        }
        let seq = self.type_of(receiver, 2)?;
        if !seq.wraps.is_empty() || !SEQUENCES.contains(&seq.name.as_str()) {
            return None;
        }
        let (path, crate_root) = seq.at.clone().unwrap_or_else(|| self.here());
        let mut element = seq.args.last()?.trim().to_owned();
        if element.chars().all(|c| c.is_alphanumeric() || c == '_') {
            // an alias of the file where the sequence is written
            let source = parse(Family::Rust, &path)?;
            let root = source.tree.root_node();
            let aliased = named_children(root).into_iter().filter(|item| item.kind() == "type_item")
                .find(|item| item.child_by_field_name("name").is_some_and(|n| text(n, &source.bytes) == element))
                .and_then(|item| item.child_by_field_name("type")).map(|t| text(t, &source.bytes).trim().to_owned())?;
            element = aliased;
        }
        let inner = element.strip_prefix("Box<")?.strip_suffix('>')?.trim();
        let inner = inner.strip_prefix("dyn ").unwrap_or(inner).trim();
        let fns: Vec<String> = split_top(inner, '+').into_iter().map(|b| b.trim().to_owned()).filter(|b| fn_args(b).is_some()).collect();
        let [f] = &fns[..] else { return None };
        let written = fn_args(f)?.into_iter().nth(j)?;
        let mut written = written.trim();
        loop {
            let before = written;
            written = written.trim_start_matches('&').trim_start();
            if written.starts_with('\'') {
                written = written.split_once(' ').map(|(_, r)| r).unwrap_or("").trim_start();
            }
            written = written.strip_prefix("mut ").unwrap_or(written).trim_start();
            if written == before {
                break;
            }
        }
        let ty = parse_type(written).filter(|t| t.wraps.is_empty() && !t.is_self)?;
        let t = self.resolve_type_at(&ty, &path, &crate_root)?;
        Some(Ty { node: Some(t.id), name: t.name.clone(), ..ty })
    }

    /// The argument types of the `Fn*` type of the `i`-th parameter (receiver excluded) of a Rust function.
    pub(super) fn fn_param_args(&self, m: &MethodFact, i: usize) -> Option<Vec<String>> {
        let line = m.line?;
        let mut cache = self.decl_files.borrow_mut();
        if !cache.files.contains_key(&m.path) {
            if cache.order.len() >= CACHE_FILES {
                let old = cache.order.remove(0);
                cache.files.remove(&old);
            }
            cache.order.push(m.path.clone());
            let parsed = parse(Family::Rust, &m.path);
            cache.files.insert(m.path.clone(), parsed);
        }
        let source = cache.files.get(&m.path)?.as_ref()?;
        let src = &source.bytes[..];
        let func = function_at_line(source.tree.root_node(), line)?;
        let parameters: Vec<Node> = named_children(func.child_by_field_name("parameters")?).into_iter().filter(|p| p.kind() == "parameter").collect();
        let written = text(parameters.get(i)?.child_by_field_name("type")?, src).trim().to_owned();
        let bare = written.trim_start_matches('&').trim_start();
        let bare = bare.strip_prefix("mut ").unwrap_or(bare).trim_start();
        let bare = bare.strip_prefix("impl ").or_else(|| bare.strip_prefix("dyn ")).unwrap_or(bare).trim();
        let mut fns: Vec<String> = split_top(bare, '+').into_iter().map(|b| b.trim().to_owned()).filter(|b| fn_args(b).is_some()).collect();
        if fns.is_empty() && bare.chars().all(|c| c.is_alphanumeric() || c == '_') {
            // a type parameter: its `Fn*` bounds in the generics or the `where` clause
            for child in named_children(func) {
                if !matches!(child.kind(), "type_parameters" | "where_clause") {
                    continue;
                }
                for item in named_children(child) {
                    let item = text(item, src).trim();
                    if let Some((head, rest)) = item.split_once(':') {
                        if head.trim() == bare && !rest.starts_with(':') {
                            fns.extend(split_top(rest, '+').into_iter().map(|b| b.trim().to_owned()).filter(|b| fn_args(b).is_some()));
                        }
                    }
                }
            }
        }
        if fns.is_empty() && bare.chars().all(|c| c.is_alphanumeric() || c == '_') {
            // a type alias of the callee's file (`type Down = fn(&mut P, St);`)
            let root = source.tree.root_node();
            for item in named_children(root) {
                if item.kind() == "type_item" && item.child_by_field_name("name").is_some_and(|n| text(n, src) == bare) {
                    if let Some(aliased) = item.child_by_field_name("type").map(|t| text(t, src).trim().to_owned()) {
                        if fn_args(&aliased).is_some() {
                            fns.push(aliased);
                        }
                    }
                }
            }
        }
        if fns.len() != 1 {
            return None;
        }
        fn_args(&fns[0])
    }

    pub(super) fn find_decl<'t>(&self, name: &str, at: Node<'t>) -> Lookup<'t> {
        let f = self.ctx.family;
        let src = self.src;
        let mut child = at;
        let mut result = Lookup::Missing;
        while let Some(parent) = child.parent() {
            let kind = parent.kind();
            if let Some((_, binder_field)) = self.syntax.binders.iter().find(|(k, _)| *k == kind) {
                if let Some(pattern) = parent.child_by_field_name(binder_field) {
                    // the pattern binds the name for the body, not for the iterated expression; a match guard
                    // (`P if cond`, inside the `match_pattern`) sees the bindings of `P`
                    let bound = if pattern.kind() == "match_pattern" { named_children(pattern).into_iter().next().unwrap_or(pattern) } else { pattern };
                    let inside = bound.start_byte() <= at.start_byte() && at.end_byte() <= bound.end_byte();
                    // the matched value (`if let P = value`, `match value`) is outside the pattern's scope
                    let in_value = kind != "match_arm" && parent.child_by_field_name("value").is_some_and(|v| v.start_byte() <= at.start_byte() && at.end_byte() <= v.end_byte());
                    let after = !in_value && match parent.child_by_field_name("body") {
                        Some(body) => body.start_byte() <= at.start_byte() && at.end_byte() <= body.end_byte(),
                        None => at.start_byte() >= bound.end_byte(),
                    };
                    if !inside && after && identifiers(bound, src).iter().any(|b| b == name) {
                        result = Lookup::Shadowed;
                        // `for PAT in EXPR` binds the items of EXPR
                        if f == Family::Rust && kind == "for_expression" {
                            let item = parent.child_by_field_name("value").and_then(|v| self.type_of(v, 2)).and_then(|t| self.iterate(&t));
                            if let Some(Some(ty)) = self.bind_pattern(pattern, name, item) {
                                result = Lookup::Typed(ty);
                            }
                        } else if f == Family::Rust {
                            // `if let P = e`, `while let P = e`, `match e { P => … }`
                            let scrutinee = if kind == "match_arm" {
                                parent.parent().and_then(|b| b.parent()).filter(|m| m.kind() == "match_expression").and_then(|m| m.child_by_field_name("value"))
                            } else {
                                parent.child_by_field_name("value")
                            };
                            let pattern = if pattern.kind() == "match_pattern" { named_children(pattern).into_iter().next().unwrap_or(pattern) } else { pattern };
                            let paired = scrutinee.and_then(|v| self.bind_pairs(pattern, v, name));
                            if let Some(Some(ty)) = paired.or_else(|| self.bind_pattern(pattern, name, scrutinee.and_then(|v| self.type_of(v, 2)))) {
                                result = Lookup::Typed(ty);
                            }
                        } else if f == Family::Go && kind == "type_switch_statement" {
                            // in a `case T:` with one type the name is a `T`
                            let mut case = at;
                            while let Some(up) = case.parent().filter(|_| case.kind() != "type_case") {
                                case = up;
                            }
                            let mut cursor = case.walk();
                            let types: Vec<Node> = case.children_by_field_name("type", &mut cursor).filter(|t| t.is_named()).collect();
                            if let ("type_case", [one]) = (case.kind(), &types[..]) {
                                if let Some(ty) = parse_type(text(*one, src)).and_then(|t| self.resolved(t)) {
                                    result = Lookup::Typed(ty);
                                }
                            }
                        } else if let Some(ty) = self.loop_variable(parent, pattern, name) {
                            result = Lookup::Typed(ty);
                        }
                        break;
                    }
                }
            }
            // `if let P = e { … }` / `while let P = e { … }` (also in a `let_chain`): the
            // condition is a sibling of the body, not its ancestor
            if f == Family::Rust && matches!(kind, "if_expression" | "while_expression") {
                let in_body = parent.child_by_field_name(if kind == "if_expression" { "consequence" } else { "body" }).is_some_and(|b| b.id() == child.id());
                let condition = parent.child_by_field_name("condition");
                if let (true, Some(condition)) = (in_body, condition) {
                    let lets: Vec<Node> = if condition.kind() == "let_chain" { named_children(condition) } else { vec![condition] };
                    let bound = lets.into_iter().rev().filter(|l| l.kind() == "let_condition").find_map(|l| {
                        let pattern = l.child_by_field_name("pattern")?;
                        identifiers(pattern, src).iter().any(|b| b == name).then_some((l, pattern))
                    });
                    if let Some((l, pattern)) = bound {
                        let value = l.child_by_field_name("value");
                        let paired = value.and_then(|v| self.bind_pairs(pattern, v, name));
                        let bound = paired.or_else(|| self.bind_pattern(pattern, name, value.and_then(|v| self.type_of(v, 2))));
                        result = match bound {
                            Some(Some(ty)) => Lookup::Typed(ty),
                            _ => Lookup::Shadowed,
                        };
                        break;
                    }
                }
            }
            // Go `for k, v := range X { … }`: the clause is a sibling of the body, not its ancestor
            if f == Family::Go && kind == "for_statement" {
                if let Some(clause) = named_children(parent).into_iter().find(|c| c.kind() == "range_clause" && c.end_byte() <= child.start_byte()) {
                    if let Some(left) = clause.child_by_field_name("left") {
                        if identifiers(left, src).iter().any(|b| b == name) {
                            result = self.loop_variable(clause, left, name).map_or(Lookup::Shadowed, Lookup::Typed);
                            break;
                        }
                    }
                }
            }
            // the C++ names a condition, a structured binding or an init-capture declares
            if f == Family::Cpp {
                if let Some(found) = self.cpp_binding(parent, child, name) {
                    result = found;
                    break;
                }
            }
            // RS-04: an item of a block is seen in the whole block
            if f == Family::Rust && kind == "block" {
                let item = named_children(parent).into_iter().find(|s| matches!(s.kind(), "static_item" | "const_item" | "struct_item")
                    && s.child_by_field_name("name").is_some_and(|n| text(n, src) == name));
                let later = named_children(parent).into_iter().any(|s| s.kind() == "let_declaration" && s.end_byte() <= child.start_byte()
                    && decls(f, s, src).iter().any(|d| d.name == name));
                // (a tuple struct is constructed, and hides a function of its name)
                let item = item.filter(|i| i.kind() != "struct_item" || self.facts.functions.contains_key(&(Family::Rust, name.to_owned())));
                if let (Some(item), false) = (item, later) {
                    result = match item.child_by_field_name("type").filter(|_| item.kind() != "struct_item") {
                        Some(t) => Lookup::Found(Decl { name: name.to_owned(), ty: Some(text(t, src).to_owned()), value: None, constructs: false }),
                        None => Lookup::Shadowed,
                    };
                    break;
                }
            }
            let preceding = named_children(parent).into_iter().rev().filter(|s| s.end_byte() <= child.start_byte());
            if let Some((stmt, d)) = preceding.flat_map(|s| decls(f, s, src).into_iter().map(move |d| (s, d))).find(|(_, d)| d.name == name) {
                // `let (a, b) = EXPR;` binds the components of EXPR's (or the written) type
                if f == Family::Rust && d.ty.is_none() && d.value.is_none() && stmt.kind() == "let_declaration" {
                    if let Some(pattern) = stmt.child_by_field_name("pattern") {
                        let value = stmt.child_by_field_name("value");
                        if stmt.child_by_field_name("type").is_none() {
                            if let Some(Some(ty)) = value.and_then(|v| self.bind_pairs(pattern, v, name)) {
                                result = Lookup::Typed(ty);
                                break;
                            }
                        }
                        let item = match stmt.child_by_field_name("type") {
                            Some(t) => parse_type(text(t, src)).and_then(|t| self.resolved(t)),
                            None => value.and_then(|v| self.type_of(v, 2)),
                        };
                        if let Some(Some(ty)) = self.bind_pattern(pattern, name, item) {
                            result = Lookup::Typed(ty);
                            break;
                        }
                    }
                }
                // `a, b, err := f()` binds the results of f in order
                if f == Family::Go && d.ty.is_none() && d.value.is_none() && stmt.kind() == "short_var_declaration" {
                    if let (Some(left), Some(right)) = (stmt.child_by_field_name("left"), stmt.child_by_field_name("right")) {
                        let values = named_children(right);
                        let pos = named_children(left).iter().position(|n| text(*n, src) == name);
                        // `v, ok := x.(T)`, `v, ok := m[k]`, `v, ok := <-c`
                        if values.len() == 1 && names_two(left) && matches!(values[0].kind(), "type_assertion_expression" | "index_expression" | "unary_expression") {
                            result = match pos {
                                Some(0) => self.type_of(values[0], 2).map_or(Lookup::Shadowed, Lookup::Typed),
                                _ => Lookup::Shadowed,
                            };
                            break;
                        }
                        if let (1, Some(pos)) = (values.len(), pos) {
                            result = match self.type_of(values[0], 2) {
                                Some(ty) if ty.name == TUPLE && ty.wraps.is_empty() => {
                                    let at = ty.at.clone().unwrap_or_else(|| self.here());
                                    go_rules::result_at(&ty.args, pos).and_then(|t| self.typed_text(t, &at)).map_or(Lookup::Shadowed, Lookup::Typed)
                                }
                                _ => Lookup::Shadowed,
                            };
                            break;
                        }
                    }
                }
                result = Lookup::Found(d);
                break;
            }
            if self.syntax.lambdas.contains(&kind) || self.syntax.functions.contains(&kind) {
                if let Some(p) = params(f, parent, src).into_iter().find(|p| p.name == name) {
                    let lambda = self.syntax.lambdas.contains(&kind) && p.ty.is_none();
                    let typed = match f {
                        Family::Rust if lambda => self.closure_item(parent, name).or_else(|| self.closure_callee_arg(parent, name)).or_else(|| self.rust_parameter(parent, name)),
                        Family::Rust if p.ty.is_none() => self.rust_parameter(parent, name),
                        _ => None,
                    };
                    result = match typed {
                        Some(ty) => Lookup::Typed(ty),
                        None => Lookup::Found(p),
                    };
                    break;
                }
                if self.syntax.functions.contains(&kind) {
                    if f == Family::Cpp {
                        if let Lookup::Missing = result {
                            result = self.cpp_global(name, parent);
                        }
                    }
                    // a package-level `var` of the file, wherever it is written
                    if f == Family::Go {
                        if let (Lookup::Missing, Some(root)) = (&result, parent.parent()) {
                            let found: Vec<Decl> = named_children(root).into_iter().filter(|s| matches!(s.kind(), "var_declaration" | "const_declaration"))
                                .flat_map(|s| decls(f, s, src)).filter(|d| d.name == name).collect();
                            if found.len() == 1 {
                                result = Lookup::Found(found.into_iter().next().unwrap());
                            }
                        }
                    }
                    break;
                }
            }
            child = parent;
        }
        result
    }
}

impl<'a> Eval<'a> {
}

impl<'a> Eval<'a> {
    /// the call is on the handle itself, not on what it holds: C++ `p.reset()` against
    /// `p->reset()`, Rust `Arc<T>::clone`.
    pub(super) fn of_handle(&self, ty: &Ty, name: &str, call: Node) -> bool {
        let Some(handle) = ty.handle.0 else { return false };
        match self.ctx.family {
            Family::Cpp => {
                matches!(handle, "unique_ptr" | "shared_ptr")
                    && call.child_by_field_name("function").and_then(|f| f.child_by_field_name("operator")).is_some_and(|o| text(o, self.src) == ".")
            }
            Family::Rust => HANDLE_METHODS.contains(&name),
            _ => false,
        }
    }

    /// The decision for one site.
    pub(super) fn decide(&self, call: Node, caller: &GraphNode) -> Option<Decision> {
        let shape = shape(self.ctx.family, call, self.src)?;
        match shape {
            Shape::Method { receiver, name, arity } => {
                // a Go method expression `(*T).M(x)`
                if self.ctx.family == Family::Go && receiver.kind() == "parenthesized_expression" {
                    let written = text(receiver, self.src).trim_start_matches('(').trim_end_matches(')').trim();
                    if let Some(named) = written.strip_prefix('*').map(str::trim).filter(|n| n.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))) {
                        let first = named.split('.').next().unwrap_or(named);
                        if matches!(self.find_decl(first, call), Lookup::Missing) {
                            if let Some(t) = parse_type(named).and_then(|t| self.resolved(t)).and_then(|t| self.resolve_type(&t)) {
                                return self.lookup(&t, &name, None, false).map(|m| Decision::Edge(m.id, "method_expression"));
                            }
                        }
                    }
                }
                let typed = self.type_of(receiver, 0);
                let Some(mut ty) = typed else {
                    return (self.ctx.family == Family::Rust).then(|| self.external_trait_method(receiver, &name, call)
                        .or_else(|| self.rust_local_extension(&name, call).map(|m| Decision::Edge(m.id, "local_extension_trait")))
                        .or_else(|| self.rust_extension(&name, None).map(|id| Decision::Edge(id, "extension_trait")))).flatten();
                };
                // a lock guard derefs to its content (a std `LockResult` has no methods of the
                // repository: the call can only be on the guard of an async lock)
                if self.ctx.family == Family::Rust && ty.wraps.first().map(String::as_str) == Some("LockResult") {
                    ty.wraps.remove(0);
                }
                if !ty.wraps.is_empty() {
                    return None;
                }
                if self.of_handle(&ty, &name, call) {
                    return None;
                }
                let t = self.resolve_type(&ty)?;
                match self.lookup_call(&t, &name, Some(arity), ty.is_static, call) {
                    Some(m) => Some(Decision::Edge(m.id, if ty.is_static { "static_member" } else { "receiver_type" })),
                    None => {
                        // a method the type does not have, on the target of its `Deref`
                        if self.ctx.family == Family::Rust && !ty.is_static && !HANDLE_METHODS.contains(&name.as_str()) {
                            {
                                if let Some(target) = self.rust_deref(&t) {
                                    if let Some(m) = self.lookup_call(&target, &name, Some(arity), false, call) {
                                        return Some(Decision::Edge(m.id, "deref_target"));
                                    }
                                }
                            }
                        }
                        Some(Decision::Typed(t.name.clone(), "receiver_type"))
                    }
                }
            }
            Shape::Path { qualifier, name, arity } if self.ctx.family != Family::Cpp
                || self.resolved(parse_type(&qualifier)?).and_then(|t| self.resolve_type(&t)).is_some() => {
                // Rust module paths are decided by the Rust resolver (crate names, `use` scopes, re-exports)
                if self.ctx.family == Family::Rust {
                    // `Default::default()` where the expected type is written
                    if qualifier == "Default" && name == "default" && arity == 0 {
                        let t = self.rust_expected_type(call)?;
                        let m = self.lookup(&t, "default", Some(0), true)?;
                        return Some(Decision::Edge(m.id, "default_impl"));
                    }
                    // `Trait::m(x, …)` is `x.m(…)` on the type of `x`
                    if arity >= 1 && !qualifier.contains('<') {
                        let named = if qualifier.contains("::") { self.rust_crate_path_type(&qualifier) } else { self.resolved(parse_type(&qualifier)?).and_then(|t| self.resolve_type(&t)) };
                        if named.is_some_and(|t| t.is_interface) {
                            let first = named_children(call.child_by_field_name("arguments")?).into_iter().next()?;
                            let ty = self.type_of(first, 0)?;
                            if !ty.wraps.is_empty() {
                                return None;
                            }
                            let t = self.resolve_type(&ty)?;
                            let m = self.lookup_call(&t, &name, Some(arity - 1), false, call)?;
                            return Some(Decision::Edge(m.id, "trait_ufcs"));
                        }
                    }
                    // `Alias::f(…)`, an associated function of the aliased type (
                    // of an alias of a wrapper, the wrapper's); `T::from(x)` with several `impl From`
                    if !qualifier.contains('<') && last_identifier(&qualifier).starts_with(|c: char| c.is_ascii_uppercase()) {
                        if let Some(t) = self.rust_path_owner(&qualifier).filter(|t| !t.is_interface) {
                            if let Some(m) = self.lookup_call(&t, &name, Some(arity), true, call) {
                                return Some(Decision::Edge(m.id, "static_member"));
                            }
                        }
                    }
                    // `Command::resolve(…)` of a trait of the repository
                    if !qualifier.contains('<') && last_identifier(&qualifier).starts_with(|c: char| c.is_ascii_uppercase()) && self.rust_path_type(&qualifier).is_none()
                        && !self.facts.types.contains_key(&(Family::Rust, last_identifier(&qualifier).to_owned())) {
                        if let Some(id) = self.rust_extension(&name, Some(last_identifier(&qualifier))) {
                            return Some(Decision::Edge(id, "extension_trait"));
                        }
                    }
                    if let Some(id) = self.rust_macro_type_function(&qualifier, &name) {
                        return Some(Decision::Edge(id, "macro_type"));
                    }
                    // `E::V(…)` constructs the tuple variant `V` of the unique repository enum `E`
                    return self.rust_variant_constructor(call, &name);
                }
                let ty = self.resolved(parse_type(&qualifier)?)?;
                let t = self.resolve_type(&ty)?;
                if let Some(m) = self.lookup_call(&t, &name, Some(arity), true, call) {
                    return Some(Decision::Edge(m.id, "static_member"));
                }
                // `T::T(…)`-free construction through the type path is not a call of a member
                None
            }
            // `ns::f(…)`, a free function of a namespace seen from the call's namespaces
            Shape::Path { qualifier, name, arity } if self.ctx.family == Family::Cpp
                && self.resolved(parse_type(&qualifier)?).and_then(|t| self.resolve_type(&t)).is_none() => {
                if let Some(m) = self.cpp_free_function_in(Some(&qualifier), &name, arity, call) {
                    return Some(Decision::Edge(m.id, "free_function"));
                }
                // `leveldb::Options()`: a construction of a namespace's class
                let t = self.resolve_type(&Ty { qualifier: format!("{qualifier}::{name}"), ..Ty::named(&name) })?;
                Some(self.construct(&t, arity))
            }
            Shape::Path { .. } => None,
            Shape::New { ty, arity } => {
                let written = parse_type(&ty)?;
                let Some(t) = self.resolved(written.clone()).and_then(|r| self.resolve_type(&r)) else {
                    return (self.ctx.family == Family::Cpp && written.qualifier == written.name).then(|| self.cpp_alias_construct(&written.name, call)).flatten();
                };
                // CPP-09: `new T{a, b}` prefers a constructor taking `std::initializer_list`
                if self.ctx.family == Family::Cpp && arity > 0 && call.child_by_field_name("arguments").is_some_and(|a| a.kind() == "initializer_list")
                    && self.own_methods(&t, &t.name, None, false).iter().any(|m| m.param_types.as_ref().is_some_and(|p| p.iter().any(|x| x.contains("initializer_list"))))
                {
                    return None;
                }
                Some(self.construct(&t, arity))
            }
            Shape::Free { name, arity } => {
                // a member of the enclosing class first (it hides namespace-level functions)
                // (R2-CPP-04: a name a block declares, also by `using ns::f;`, is not the class's member)
                if self.syntax.implicit_member && (self.ctx.family != Family::Cpp || !self.cpp_block_hides(&name, call, false)) {
                    if let Lookup::Missing = self.find_decl(&name, call) {
                        if let Some(owner) = self.owner_ty() {
                            if let Some(t) = self.resolve_type(&owner) {
                                if let Some(m) = self.lookup_call(&t, &name, Some(arity), false, call).filter(|_| !self.cpp_from_dependent_base(&t, &name)) {
                                    return Some(Decision::Edge(m.id, "implicit_member"));
                                }
                            }
                        }
                    }
                }
                if self.syntax.call_constructs && (self.ctx.family != Family::Cpp || self.cpp_block_type(&name, call).is_none() && !self.cpp_template_parameter(&name, call)) {
                    if let Lookup::Missing = self.find_decl(&name, call) {
                        if let Some(t) = self.constructed(&name) {
                            return Some(self.construct(&t, arity));
                        }
                    }
                }
                // a free function visible from the call's namespace
                if self.ctx.family == Family::Cpp {
                    if let Some(m) = self.cpp_after_block_using(&name, arity, call) {
                        return Some(Decision::Edge(m.id, "free_function"));
                    }
                    if let (Lookup::Missing, false) = (self.find_decl(&name, call), self.cpp_block_hides(&name, call, false)) {
                        if let Some(m) = (!self.cpp_name_hidden(&name, call)).then(|| self.cpp_free_function(&name, arity, call)).flatten() {
                            return Some(Decision::Edge(m.id, "free_function"));
                        }
                        // `SequenceNumber(x)` constructs through an alias
                        if arity <= 1 && self.facts.functions.get(&(Family::Cpp, name.clone())).is_none_or(Vec::is_empty) {
                            if let Some(d) = self.cpp_alias_construct(&name, call) {
                                return Some(d);
                            }
                        }
                    }
                }
                let _ = caller;
                None
            }
        }
    }

    /// `x.m()` with `x` written of a type outside the repository: the method of the caller's
    /// crate implemented for a type of that name (only trait impls can add methods to a foreign type).
    pub(super) fn external_trait_method(&self, receiver: Node, name: &str, call: Node) -> Option<Decision> {
        if receiver.kind() != "identifier" || self.ctx.crate_root.is_empty() {
            return None;
        }
        let Lookup::Found(decl) = self.find_decl(text(receiver, self.src), call) else { return None };
        let ty = parse_type(decl.ty.as_deref()?)?;
        if !ty.wraps.is_empty() || self.facts.types.contains_key(&(Family::Rust, ty.name.clone())) {
            return None;
        }
        if self.rust_of_library(&ty, name) {
            return None;
        }
        let list = self.facts.methods.get(&(Family::Rust, ty.name.clone()))?;
        let mine: Vec<&MethodFact> = list.iter()
            .filter(|m| m.name == name && !m.is_signature && m.crate_root == self.ctx.crate_root).collect();
        (mine.len() == 1).then(|| Decision::Edge(mine[0].id, "external_trait_method"))
    }

    pub(super) fn construct(&self, t: &TypeFact, arity: usize) -> Decision {
        let mut names: Vec<&str> = vec![t.name.as_str()];
        names.extend(self.syntax.constructor_names.iter().copied());
        let mut found: Vec<MethodFact> = Vec::new();
        for name in names {
            found.extend(self.own_methods(t, name, Some(arity), false));
        }
        found.sort_by_key(|m| m.id);
        found.dedup_by_key(|m| m.id);
        if found.len() == 1 {
            return Decision::Edge(found[0].id, "construct");
        }
        Decision::Edge(t.id, "construct")
    }
}

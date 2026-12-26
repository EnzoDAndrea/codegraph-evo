// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the Rust rules of the common type-flow pass for the names
//! of the module tree, patterns with fields and
//! implementations told apart by the argument.
use super::*;

/// Methods many types of the standard library and of the usual crates have: an extension trait with one of these names does not tell
/// whose method is called (the list only leaves calls open).
const LIBRARY_METHODS: &[&str] = &[
    "abs", "add", "all", "append", "arg", "args", "as_bytes", "as_slice", "as_str", "build", "bytes", "capacity", "chain", "chars", "clear", "close", "cmp",
    "collect", "contains", "contains_key", "copy", "count", "create", "default", "delete", "description", "display", "div", "drain", "drop", "elapsed", "end", "ends_with",
    "entry", "eq", "exists", "extend", "file_name", "fill", "find", "finish", "flush", "fmt", "format", "from", "get", "get_ref", "hash", "height", "id", "index",
    "init", "insert", "into", "into_inner", "into_iter", "is_empty", "is_none", "is_ok", "is_some", "iter", "iter_mut", "join", "keys", "kill", "kind", "len",
    "lines", "load", "log", "max", "message", "metadata", "min", "mul", "name", "new", "now", "nth", "ok", "open", "output", "parent", "parse", "partial_cmp",
    "path", "pop", "pow", "print", "push", "push_str", "query", "range", "recv", "remove", "replace", "reserve", "reset", "resize", "retain", "reverse", "round",
    "run", "save", "seek", "send", "set", "size", "sleep", "sort", "source", "spawn", "split", "sqrt", "start", "starts_with", "status", "stop", "store", "sub", "sum", "swap",
    "take", "text", "to_string", "to_vec", "trim", "truncate", "try_from", "try_into", "update", "url", "value", "values", "wait", "width", "with", "write", "write_all", "write_str",
    "zip",
];

/// The paths a `use` argument imports everything from: `a::{b::*, C}` → `a::b`.
fn rust_use_globs(argument: &str) -> Vec<String> {
    let marked = argument.replace('*', "__glob");
    rust_use_paths(&marked).into_iter().filter_map(|(path, _)| path.strip_suffix("::__glob").map(str::to_owned)).collect()
}

/// Replaces whole words of a written type.
pub(super) fn replace_words(text: &str, words: &[String], by: &[String]) -> String {
    let (mut out, mut word) = (String::new(), String::new());
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        // (`'a` is a lifetime, not a parameter of that name)
        let at = words.iter().position(|w| *w == word).filter(|_| !out.ends_with('\''));
        out.push_str(at.map_or(word.as_str(), |i| by[i].as_str()));
        word.clear();
        out.push(c);
    }
    out.trim_end().to_owned()
}

pub(super) fn mentions(text: &str, words: &[String]) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| words.iter().any(|x| x == w))
}

/// A written type without blanks, lifetimes and `mut`: `&'a mut T` → `&T`.
fn bare(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text.trim();
    while let Some(at) = rest.find('\'') {
        out.push_str(&rest[..at]);
        rest = rest[at + 1..].trim_start_matches(|c: char| c.is_alphanumeric() || c == '_').trim_start();
    }
    out.push_str(rest);
    out.replace("mut ", "").replace("dyn ", "dyn#").chars().filter(|c| !c.is_whitespace()).collect()
}

impl<'a> Eval<'a> {
    fn type_fact(&self, id: NodeId) -> Option<TypeFact> {
        let (f, name) = self.facts.type_of_id.get(&id)?;
        self.facts.types.get(&(*f, name.clone()))?.iter().find(|t| t.id == id).cloned()
    }

    /// the type a name or path written in the scope `scope` of `file` denotes through the module tree and the `use`s.
    /// Some(None): a type alias, no type of its own. None: not known there.
    pub(super) fn rust_declared(&self, ty: &Ty, file: &str, scope: &str) -> Option<Option<TypeFact>> {
        let paths = self.facts.rust_paths.as_ref()?;
        let written = if ty.qualifier.contains("::") { ty.qualifier.as_str() } else { ty.name.as_str() };
        if written.contains(['<', ' ']) {
            return None;
        }
        match paths.types(file, scope, written)[..] {
            [one] => self.type_fact(one).map(Some),
            [] => (!paths.aliases(file, scope, written).is_empty()).then_some(None),
            _ => None,
        }
    }

    /// the type an alias names, under the written wrappers, with the arguments
    /// of a generic one in place of its parameters.
    pub(super) fn rust_alias(&self, ty: &Ty, at: &Place) -> Option<Ty> {
        if self.ctx.family != Family::Rust || !ty.name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let written = if ty.qualifier.contains("::") { ty.qualifier.as_str() } else { ty.name.as_str() };
        let found = match self.facts.rust_paths.as_ref() {
            Some(paths) if !written.contains(['<', ' ']) => paths.aliases(&at.0, place_scope(&at.1).1, written),
            _ => Vec::new(),
        };
        let alias = match found[..] {
            [one] => self.facts.rust_aliases.get(&one)?,
            [] => return self.rust_alias_by_file(ty, &(at.0.clone(), place_scope(&at.1).0.to_owned())),
            _ => return None,
        };
        let target = if alias.parameters.is_empty() {
            alias.target.clone()
        } else if alias.parameters.len() == ty.args.len() {
            let place = ty.at.clone().unwrap_or_else(|| at.clone());
            let arguments: Vec<String> = ty.args.iter().map(|a| self.typed_text(a, &place).and_then(|t| self.portable(&t)).unwrap_or_else(|| a.clone())).collect();
            replace_words(&alias.target, &alias.parameters, &arguments)
        } else {
            return None;
        };
        let mut out = parse_type(&target)?;
        if out.name == ty.name && (out.qualifier == out.name || out.qualifier == ty.qualifier) {
            return None;
        }
        let mut wraps = ty.wraps.clone();
        wraps.extend(out.wraps);
        out.wraps = wraps;
        self.placed(out, &alias.at)
    }

    /// the function a name or path written at the call denotes.
    pub(super) fn rust_path_function(&self, written: &str) -> Option<NodeId> {
        let paths = self.facts.rust_paths.as_ref()?;
        match paths.functions(&self.ctx.path, &self.scope, written)[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// The same, or all of them when each is written for a build configuration of its own.
    pub(super) fn rust_path_decision(&self, written: &str) -> Option<Decision> {
        let found = self.facts.rust_paths.as_ref()?.functions(&self.ctx.path, &self.scope, written);
        if let [one] = found[..] {
            return Some(Decision::Edge(one, "module_function"));
        }
        let definitions: Vec<(String, usize, Option<usize>)> = found.iter().filter_map(|id| self.facts.rust_function(*id))
            .filter_map(|m| Some((m.path.clone(), m.line?, m.arity))).collect();
        (found.len() > 1 && definitions.len() == found.len() && rust_cfg_alternatives(&definitions)).then(|| Decision::Alternatives(found, "cfg_alternative"))
    }

    /// `T::f(…)` with `T` a type of the repository no declaration shows (`bitflags! { struct T … }`): the
    /// one function `f` the repository implements for that name.
    pub(super) fn rust_macro_type_function(&self, qualifier: &str, name: &str) -> Option<NodeId> {
        let owner = last_identifier(qualifier);
        if qualifier.contains('<') || owner == "Self" || self.facts.types.contains_key(&(Family::Rust, owner.to_owned())) || self.rust_path_type(qualifier).is_some() {
            return None;
        }
        let all: Vec<&MethodFact> = self.facts.methods.get(&(Family::Rust, owner.to_owned()))?.iter().filter(|m| m.name == name && !m.is_signature).collect();
        let [one] = all[..] else { return None };
        // the name comes from the crate that writes the implementation (one of another crate may have an `f` of its own)
        let names = self.rust_names(&self.ctx.path);
        let head = match qualifier.split_once("::") {
            Some((head, _)) => head.trim().to_owned(),
            None => match names.paths.get(owner).map(Vec::as_slice) {
                Some([path]) => path.split("::").next().unwrap_or("").trim().to_owned(),
                Some(_) => return None,
                None if one.path == self.ctx.path => "self".to_owned(),
                None => return None,
            },
        };
        let home = match head.as_str() {
            "crate" | "self" | "super" => one.crate_root == self.ctx.crate_root,
            module if names.modules.contains(module) => one.crate_root == self.ctx.crate_root,
            _ => rust_crate_name(&one.crate_root).as_deref() == Some(head.as_str()),
        };
        (home && !one.crate_root.is_empty()).then_some(one.id)
    }

    /// a type of the repository that implements `Iterator` (`next`) or `IntoIterator` (`into_iter`), as an
    /// iterator over the `Item` its implementation writes.
    pub(super) fn rust_iterator(&self, ty: &Ty, method: &str) -> Option<Ty> {
        if self.ctx.family != Family::Rust || !ty.wraps.is_empty() || ty.is_static {
            return None;
        }
        let t = self.resolve_type(ty)?;
        let of = if method == "next" { "Iterator" } else { "IntoIterator" };
        let mut items: Vec<(String, Place)> = Vec::new();
        for m in self.own_methods(&t, method, None, false).into_iter().filter(|m| m.rust_trait_impl) {
            if last_identifier(&self.rust_implemented_trait(&m)?) != of {
                return None;
            }
            let (types, parameters) = self.rust_implementation(&m)?;
            let mut item = types.into_iter().find(|(n, _)| n == "Item")?.1;
            if mentions(&item, &parameters) {
                if parameters.len() != ty.args.len() {
                    return None;
                }
                item = self.with_arguments(&item, &parameters, ty);
            }
            items.push((item, m.place()));
        }
        // (`impl IntoIterator for X` and `for &X` may give the same item by value and by reference)
        let same = |a: &str| bare(a).replace('&', "");
        items.dedup_by(|a, b| same(&a.0) == same(&b.0) && a.1 .0 == b.1 .0);
        let [(item, at)] = &items[..] else { return None };
        Some(Self::iterator(item.clone(), Some(at.clone())))
    }

    /// The type a path before `::f` names, with the wrappers of an alias.
    pub(super) fn rust_path_type(&self, qualifier: &str) -> Option<Ty> {
        if qualifier.contains('<') {
            return None;
        }
        if !qualifier.contains("::") {
            return self.resolved(parse_type(qualifier)?);
        }
        if let Some(t) = self.rust_crate_path_type(qualifier) {
            return Some(Ty { node: Some(t.id), ..Ty::named(&t.name) });
        }
        self.rust_alias(&parse_type(qualifier)?, &self.here())
    }

    /// the type whose associated functions `T::f` names: never the content of a wrapper an alias
    /// stands for (`type Shared = Rc<T>`: `Shared::default` is `Rc`'s).
    pub(super) fn rust_path_owner(&self, qualifier: &str) -> Option<TypeFact> {
        let ty = self.rust_path_type(qualifier).filter(|t| t.wraps.is_empty() && t.handle.0.is_none())?;
        self.resolve_type(&ty)
    }

    /// The value of `T::f(…)` with `T` an alias of a wrapper, or a constructor function a derive writes.
    pub(super) fn rust_associated_value(&self, qualifier: &str, name: &str, arity: usize) -> Option<Ty> {
        let ty = self.rust_path_type(qualifier)?;
        if ty.handle.0.is_some() || !ty.wraps.is_empty() {
            return matches!(name, "new" | "default" | "from" | "pin" | "clone").then_some(ty);
        }
        // (`Default::default`, `From::from`: declared nowhere in the source, they return `Self`)
        let t = self.resolve_type(&ty)?;
        (matches!((name, arity), ("default", 0) | ("from", 1)) && !t.is_interface && self.own_methods(&t, name, None, true).is_empty())
            .then(|| Ty { node: Some(t.id), ..Ty::named(&t.name) })
    }


    /// The struct, or the enum and its variant, a pattern `head(…)` / `head { … }` names, matched against `item`.
    fn rust_pattern_type(&self, head: &str, item: Option<&Ty>, at: Node) -> Option<(TypeFact, Option<String>)> {
        let head: String = head.chars().filter(|c| !c.is_whitespace()).collect();
        let head = head.split("::<").next()?;
        let (qualifier, last) = head.rsplit_once("::").map_or((None, head), |(q, l)| (Some(q), l));
        if let Some(t) = item.filter(|t| t.wraps.is_empty()).and_then(|t| self.resolve_type(t)) {
            let same = qualifier.is_none_or(|q| {
                let q = q.rsplit("::").next().unwrap_or(q);
                q == t.name || q == "Self"
            }) || qualifier.and_then(|q| self.rust_path_owner(q)).is_some_and(|o| o.id == t.id);
            if same && self.rust_variant_kind(&t, last).is_some() {
                return Some((t, Some(last.to_owned())));
            }
        }
        if let Some(t) = qualifier.and_then(|q| self.rust_path_owner(q)) {
            if self.rust_variant_kind(&t, last).is_some() {
                return Some((t, Some(last.to_owned())));
            }
        }
        if let Some(t) = self.rust_path_owner(head) {
            return Some((t, None));
        }
        qualifier.is_none().then(|| self.rust_glob_variant(last, at)).flatten().map(|(t, v)| (t, Some(v)))
    }

    /// The fields of a struct or of a variant: (name, None for a position; written type).
    fn rust_fields(&self, t: &TypeFact, variant: Option<&str>) -> Option<Vec<(Option<String>, String)>> {
        let read = |body: Node, src: &[u8]| -> Vec<(Option<String>, String)> {
            if body.kind() == "ordered_field_declaration_list" {
                let mut cursor = body.walk();
                return body.children_by_field_name("type", &mut cursor).map(|t| (None, text(t, src).to_owned())).collect();
            }
            named_children(body).into_iter().filter(|f| f.kind() == "field_declaration")
                .filter_map(|f| Some((Some(text(f.child_by_field_name("name")?, src).to_owned()), text(f.child_by_field_name("type")?, src).to_owned()))).collect()
        };
        match variant {
            Some(v) => self.rust_with_variant(t, v, |v, src| Some(read(v.child_by_field_name("body")?, src))),
            None => self.with_parsed(&t.path, |root, src| {
                let item = class_at(Family::Rust, root, src, t).filter(|i| i.kind() == "struct_item")?;
                Some(read(item.child_by_field_name("body")?, src))
            }),
        }
    }

    /// The type of a field of `t` written `written`, with the arguments of the matched value for the parameters of `t`.
    /// The type written for a member of an instance `ty` of the generic type `t`, when it names a parameter.
    pub(super) fn rust_instance_member(&self, t: &TypeFact, ty: &Ty, written: &str) -> Option<Ty> {
        mentions(written, &self.type_params(Family::Rust, t)).then(|| self.rust_member_type(t, Some(ty), written)).flatten()
    }


    /// The implementation a method is written in: its associated types (name, written type), and the arguments of the type it is for
    /// (`impl<V> Table<V>`: `V`).
    fn rust_implementation(&self, m: &MethodFact) -> Option<(Vec<(String, String)>, Vec<String>)> {
        let line = m.line?;
        self.with_parsed(&m.path, |root, src| {
            let mut n = function_at_line(root, line)?;
            while n.kind() != "impl_item" {
                n = n.parent()?;
            }
            let types = n.child_by_field_name("body").map(named_children).unwrap_or_default().into_iter().filter(|c| c.kind() == "type_item")
                .filter_map(|c| Some((text(c.child_by_field_name("name")?, src).to_owned(), text(c.child_by_field_name("type")?, src).to_owned()))).collect();
            let mut of = n.child_by_field_name("type")?;
            while of.kind() == "reference_type" {
                of = of.child_by_field_name("type")?;
            }
            let arguments = of.child_by_field_name("type_arguments").map(named_children).unwrap_or_default().into_iter()
                .filter(|a| a.kind() != "lifetime").map(|a| text(a, src).to_owned()).collect();
            Some((types, arguments))
        })
    }

    /// `written` with the associated types of the implementation in place of `Self::X`; None when one is not written there.
    pub(super) fn rust_associated_type(&self, m: &MethodFact, written: &str) -> Option<String> {
        let (types, _) = self.rust_implementation(m)?;
        let mut out = String::new();
        let mut rest = written;
        while let Some(at) = rest.find("Self::") {
            out.push_str(&rest[..at]);
            let after = &rest[at + 6..];
            let end = after.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(after.len());
            out.push_str(&types.iter().find(|(n, _)| *n == after[..end])?.1);
            rest = &after[end..];
        }
        out.push_str(rest);
        Some(out)
    }

    /// The type a type of the repository dereferences to, with a `Deref` of its own.
    pub(super) fn rust_deref(&self, t: &TypeFact) -> Option<TypeFact> {
        let own = self.own_methods(t, "deref", None, false);
        let [deref] = &own[..] else { return None };
        let target = self.returned(deref, t).filter(|r| r.wraps.is_empty() && !structural(r))?;
        self.resolve_type(&target).filter(|target| target.id != t.id)
    }

    /// What a method returns on an instance of a generic type, when the written result names a parameter of its implementation.
    pub(super) fn rust_instance_result(&self, m: &MethodFact, t: &TypeFact, ty: &Ty) -> Option<Ty> {
        let (_, parameters) = self.rust_implementation(m)?;
        let mut written = m.return_type.clone()?;
        if written.contains("Self::") {
            written = self.rust_associated_type(m, &written)?;
        }
        if parameters.len() != ty.args.len() || !mentions(&written, &parameters) {
            return None;
        }
        let out = self.with_arguments(&written, &parameters, ty);
        self.placed(self.with_self(parse_type(&out)?, t), &m.place())
    }

    /// `written` with the arguments of `ty` in place of the parameters (`_` for one that is no type of the repository).
    pub(super) fn with_arguments(&self, written: &str, parameters: &[String], ty: &Ty) -> String {
        let place = ty.at.clone().unwrap_or_else(|| self.here());
        let arguments: Vec<String> = ty.args.iter().map(|a| self.typed_text(a, &place).and_then(|t| self.portable(&t)).unwrap_or_else(|| "_".to_owned())).collect();
        replace_words(written, parameters, &arguments)
    }

    /// The iterator types of the standard library: `btree_map::Values<K, V>`, `slice::Iter<T>`.
    pub(super) fn rust_std_iterator(&self, ty: &Ty, at: &Place) -> Option<Ty> {
        if self.ctx.family != Family::Rust || !ty.wraps.is_empty() {
            return None;
        }
        let item = match (ty.name.as_str(), &ty.args[..]) {
            ("Iter" | "IterMut" | "IntoIter", [k, v]) => format!("({k}, {v})"),
            ("Iter" | "IterMut" | "IntoIter" | "Drain", [t]) => t.clone(),
            ("Keys" | "IntoKeys", [k, _]) => k.clone(),
            ("Values" | "ValuesMut" | "IntoValues", [_, v]) => v.clone(),
            _ => return None,
        };
        // (written with the module of the standard library, or imported from it)
        let names = self.rust_names(&at.0);
        let head = ty.qualifier.split("::").next().unwrap_or("").trim();
        let full = names.paths.get(head).and_then(|p| p.first()).map_or(head, String::as_str);
        matches!(full.split("::").next(), Some("std" | "core" | "alloc")).then(|| Self::iterator(item, Some(ty.at.clone().unwrap_or_else(|| at.clone()))))
    }

    /// a bare name that the one `use E::*` around `at` (or of the file) with that variant brings in, when
    /// the module gives it no other meaning.
    pub(super) fn rust_glob_variant(&self, name: &str, at: Node) -> Option<(TypeFact, String)> {
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let paths = self.facts.rust_paths.as_ref()?;
        if !paths.types(&self.ctx.path, &self.scope, name).is_empty() || !paths.functions(&self.ctx.path, &self.scope, name).is_empty() {
            return None;
        }
        let mut found: Vec<TypeFact> = Vec::new();
        let mut n = at;
        while let Some(parent) = n.parent() {
            for child in named_children(parent).into_iter().filter(|c| c.kind() == "use_declaration") {
                let Some(argument) = child.child_by_field_name("argument") else { continue };
                for prefix in rust_use_globs(text(argument, self.src)) {
                    let Some(t) = self.rust_path_owner(&prefix) else { continue };
                    if self.rust_variant_kind(&t, name).is_some() && !found.iter().any(|f| f.id == t.id) {
                        found.push(t);
                    }
                }
            }
            if parent.kind() == "mod_item" {
                break;
            }
            n = parent;
        }
        let [one] = &found[..] else { return None };
        Some((one.clone(), name.to_owned()))
    }

    /// `x.m()` with `x` of no type of the repository: the one method `m` of the repository, when a trait
    /// that the scope of the call sees declares it. A name that library types have too is not proven.
    pub(super) fn rust_extension(&self, name: &str, of: Option<&str>) -> Option<NodeId> {
        if LIBRARY_METHODS.contains(&name) || HANDLE_METHODS.contains(&name) || KEEP.contains(&name) || UNWRAP.contains(&name) || LOCK_ACCESS.contains(&name)
            || ITEM_CLOSURES.contains(&name) || KEEP_ITEM.contains(&name) || ONE_ITEM.contains(&name) {
            return None;
        }
        let paths = self.facts.rust_paths.as_ref()?;
        // (`Command::m()`: the implementation for that type)
        let all: Vec<&(String, bool, MethodFact)> = self.facts.rust_by_name.get(name)?.iter()
            .filter(|(owner, of_trait, _)| of.is_none_or(|o| *of_trait && o == owner)).collect();
        let mut traits: Vec<NodeId> = Vec::new();
        for (owner, of_trait, m) in &all {
            let (path, root) = m.place();
            let scope = place_scope(&root).1;
            let written = if *of_trait {
                self.rust_implemented_trait(m)?
            } else {
                owner.clone()
            };
            // (the scope of a method ends with its name)
            let module = scope.rsplit_once("::").map_or("", |(s, _)| s);
            let [t] = paths.types(&path, module, &written)[..] else { return None };
            if !self.type_fact(t)?.is_interface {
                return None;
            }
            traits.push(t);
        }
        traits.sort_unstable();
        traits.dedup();
        let [t] = traits[..] else { return None };
        let fact = self.type_fact(t)?;
        if paths.types(&self.ctx.path, &self.scope, &fact.name) != [t] {
            return None;
        }
        // (a method the trait declares without a body is no definition)
        let has_body = |m: &MethodFact| m.line.and_then(|line| self.with_parsed(&m.path, |root, _| Some(function_at_line(root, line)?.child_by_field_name("body").is_some()))) == Some(true);
        let bodies: Vec<&MethodFact> = all.iter().filter(|(_, of_trait, m)| *of_trait || has_body(m))
            .map(|(_, _, m)| m).collect();
        let [one] = bodies[..] else { return None };
        Some(one.id)
    }

    /// A type of the standard library with a method of its own by that name, most likely.
    pub(super) fn rust_of_library(&self, ty: &Ty, method: &str) -> bool {
        let names = self.rust_names(&self.ctx.path);
        let head = ty.qualifier.split("::").next().unwrap_or("").trim();
        let full = names.paths.get(head).and_then(|p| p.first()).map_or(head, String::as_str);
        LIBRARY_METHODS.contains(&method) && (matches!(full.split("::").next(), Some("std" | "core" | "alloc")) || matches!(ty.name.as_str(), "String" | "str" | "Vec" | "Option" | "Result" | "Box"))
    }

    /// The trait written in the implementation of a method, without its arguments.
    fn rust_implemented_trait(&self, m: &MethodFact) -> Option<String> {
        let line = m.line?;
        self.with_parsed(&m.path, |root, src| {
            let mut n = function_at_line(root, line)?;
            while n.kind() != "impl_item" {
                n = n.parent()?;
            }
            Some(strip_groups(text(n.child_by_field_name("trait")?, src)))
        })
    }

    fn rust_member_type(&self, t: &TypeFact, item: Option<&Ty>, written: &str) -> Option<Ty> {
        let at = t.place();
        let parameters = self.type_params(Family::Rust, t);
        let written = if mentions(written, &parameters) {
            let item = item.filter(|i| i.args.len() == parameters.len() && i.node.is_none_or(|n| n == t.id))?;
            self.with_arguments(written, &parameters, item)
        } else {
            written.to_owned()
        };
        self.placed(self.with_self(parse_type(&written)?, t), &at)
    }

    /// `head(p, …, q)`: the type each part has; None when the head is not a type or a variant of the repository.
    pub(super) fn rust_bind_tuple(&self, head: &str, pattern: Node, name: &str, item: Option<&Ty>) -> Option<Option<Option<Ty>>> {
        let (t, variant) = self.rust_pattern_type(head, item, pattern)?;
        let fields = self.rust_fields(&t, variant.as_deref())?;
        if fields.iter().any(|(n, _)| n.is_some()) {
            return None;
        }
        // (`_` is an anonymous node: a position too)
        let mut cursor = pattern.walk();
        let open = pattern.children(&mut cursor).find(|c| c.kind() == "(")?.end_byte();
        let mut cursor = pattern.walk();
        let parts: Vec<Node> = pattern.children(&mut cursor).filter(|c| c.start_byte() >= open && !matches!(c.kind(), "(" | ")" | ",") && !c.is_extra()).collect();
        let rest = parts.iter().position(|p| p.kind() == "remaining_field_pattern");
        if rest.is_none() && parts.len() != fields.len() || parts.len() > fields.len() + 1 {
            return None;
        }
        for (i, part) in parts.iter().enumerate() {
            let at = match rest {
                Some(r) if i == r => continue,
                Some(r) if i > r => fields.len() - (parts.len() - i),
                _ => i,
            };
            if let Some(found) = self.bind_pattern(*part, name, self.rust_member_type(&t, item, &fields[at].1)) {
                return Some(Some(found));
            }
        }
        Some(None)
    }

    /// `head { a, b: P, ref c, .. }`.
    pub(super) fn rust_bind_fields(&self, pattern: Node, name: &str, item: Option<Ty>) -> Option<Option<Ty>> {
        let head = text(pattern.child_by_field_name("type")?, self.src);
        let holder = self.rust_pattern_type(head, item.as_ref(), pattern);
        let fields = holder.as_ref().and_then(|(t, variant)| self.rust_fields(t, variant.as_deref())).unwrap_or_default();
        for field in named_children(pattern).into_iter().filter(|c| c.kind() == "field_pattern") {
            let written = field.child_by_field_name("name")?;
            let inner = field.child_by_field_name("pattern");
            let bound = match inner {
                Some(p) => identifiers(p, self.src).iter().any(|b| b == name),
                None => text(written, self.src) == name,
            };
            if !bound {
                continue;
            }
            let ty = holder.as_ref().and_then(|(t, _)| {
                let (_, ty) = fields.iter().find(|(n, _)| n.as_deref() == Some(text(written, self.src)))?;
                self.rust_member_type(t, item.as_ref(), ty)
            });
            return match inner {
                Some(p) => self.bind_pattern(p, name, ty),
                None => Some(ty),
            };
        }
        None
    }

    /// `A(x) | B(x)`: the type both sides give.
    pub(super) fn rust_bind_either(&self, pattern: Node, name: &str, item: Option<Ty>) -> Option<Option<Ty>> {
        let mut found: Option<Option<Ty>> = None;
        for side in named_children(pattern) {
            let ty = self.bind_pattern(side, name, item.clone())?;
            match &found {
                None => found = Some(ty),
                Some(first) if *first == ty => {}
                Some(_) => return Some(None),
            }
        }
        found
    }

    /// `[a, rest @ .., b]` of a sequence.
    pub(super) fn rust_bind_slice(&self, pattern: Node, name: &str, item: Option<Ty>) -> Option<Option<Ty>> {
        for part in named_children(pattern) {
            let whole = part.kind() == "captured_pattern" && named_children(part).last().is_some_and(|p| p.kind() == "remaining_field_pattern");
            let ty = if whole { item.clone() } else { item.as_ref().and_then(|t| self.iterate(t)) };
            if let Some(found) = self.bind_pattern(part, name, ty) {
                return Some(found);
            }
        }
        None
    }

    /// `fn f((a, b): (A, B), State { x, .. }: State)`, `|Pair(a, _): Pair|`: a name bound by the pattern of a parameter.
    pub(super) fn rust_parameter(&self, function: Node, name: &str) -> Option<Ty> {
        for p in named_children(function.child_by_field_name("parameters")?).into_iter().filter(|p| p.kind() == "parameter") {
            let (Some(pattern), Some(ty)) = (p.child_by_field_name("pattern"), p.child_by_field_name("type")) else { continue };
            if pattern.kind() != "identifier" && identifiers(pattern, self.src).iter().any(|b| b == name) {
                let ty = parse_type(text(ty, self.src)).and_then(|t| self.resolved(t));
                return self.bind_pattern(pattern, name, ty).flatten();
            }
        }
        None
    }


    /// Among implementations of one trait for the type (`impl From<A> for T`, `impl From<B> for T`), the one whose parameters
    /// are written with the types of the arguments: two of the same type cannot be written.
    pub(super) fn rust_by_argument(&self, found: &[MethodFact], args: &[Node]) -> Option<MethodFact> {
        if args.is_empty() || !found.iter().all(|m| m.rust_trait_impl) {
            return None;
        }
        let mut fits: Vec<&MethodFact> = Vec::new();
        for m in found {
            let (_, parameters) = self.rust_fn_signature(m)?;
            // (`T::add(a, b)`: the first argument is `self`)
            let skipped = args.len().checked_sub(parameters.len()).filter(|n| *n <= 1)?;
            if parameters.is_empty() {
                return None;
            }
            if parameters.iter().zip(&args[skipped..]).all(|(p, a)| self.rust_same_type(p, m, *a)) {
                fits.push(m);
            }
        }
        let [one] = fits[..] else { return None };
        Some(one.clone())
    }

    /// The argument is known to have the type written for the parameter.
    fn rust_same_type(&self, parameter: &str, m: &MethodFact, arg: Node) -> bool {
        let at = m.place();
        let owner = m.rust_header.as_ref().and_then(|_| parse_type(parameter));
        if owner.as_ref().is_some_and(|t| t.is_self) {
            return false;
        }
        let wanted = owner.and_then(|t| self.placed(t, &at)).and_then(|t| self.portable(&t)).filter(|t| t.contains("#node:"));
        if let Some(wanted) = wanted {
            // (`f(Unit)`: the name of a type is a value when the type has no fields)
            let value = |t: &Ty| !t.is_static || self.resolve_type(t).is_some_and(|t| self.rust_fields(&t, None).is_none());
            return self.type_of(arg, 1).filter(value).and_then(|t| self.portable(&t)).is_some_and(|given| given == wanted);
        }
        let parameter = bare(parameter);
        let literal = match arg.kind() {
            "string_literal" | "raw_string_literal" => Some("&str"),
            "boolean_literal" => Some("bool"),
            "char_literal" => Some("char"),
            "integer_literal" | "float_literal" => {
                let t = text(arg, self.src);
                ["u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64"].into_iter().find(|s| t.ends_with(s))
            }
            "macro_invocation" if arg.child_by_field_name("macro").is_some_and(|m| text(m, self.src) == "format") => Some("String"),
            _ => None,
        };
        if let Some(literal) = literal {
            return parameter == literal;
        }
        let Some((given, file)) = self.rust_written_type(arg) else { return false };
        // (arguments of a generic type are compared as written: only in one file)
        (file == m.path || !parameter.contains('<')) && self.rust_full(&given, &file) == self.rust_full(&parameter, &m.path)
    }

    /// The type written for a value that has no type of the repository, and the file it is written in.
    fn rust_written_type(&self, e: Node) -> Option<(String, String)> {
        match e.kind() {
            "identifier" => match self.find_decl(text(e, self.src), e) {
                Lookup::Found(Decl { ty: Some(ty), .. }) => Some((bare(&ty), self.ctx.path.clone())),
                _ => None,
            },
            "parenthesized_expression" => self.rust_written_type(named_children(e).into_iter().next()?),
            "reference_expression" => self.rust_written_type(e.child_by_field_name("value")?).map(|(t, f)| (format!("&{t}"), f)),
            "unary_expression" if text(e, self.src).starts_with('*') => {
                let (t, f) = self.rust_written_type(named_children(e).into_iter().next()?)?;
                Some((t.strip_prefix('&')?.to_owned(), f))
            }
            "field_expression" => {
                let t = self.type_of(e.child_by_field_name("value")?, 1).filter(|t| t.wraps.is_empty()).and_then(|t| self.resolve_type(&t))?;
                let name = text(e.child_by_field_name("field")?, self.src);
                let ty = self.class_fields(&t).into_iter().find(|(n, _, _)| n == name)?.1?;
                (!mentions(&ty, &self.type_params(Family::Rust, &t))).then(|| (bare(&ty), t.path.clone()))
            }
            _ => None,
        }
    }

    /// A written type with the path its first segment is imported from.
    fn rust_full(&self, written: &str, file: &str) -> String {
        let start = written.len() - written.trim_start_matches('&').len();
        let end = written[start..].find(['<', ':']).map_or(written.len(), |i| start + i);
        let head = &written[start..end];
        match self.rust_names(file).paths.get(head).map(Vec::as_slice) {
            Some([one]) => format!("{}{one}{}", &written[..start], &written[end..]),
            // (several under `cfg`: not known)
            Some(_) => format!("{written}?{file}"),
            None => written.to_owned(),
        }
    }
}

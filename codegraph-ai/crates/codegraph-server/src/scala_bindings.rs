// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Scala call sites resolved
//! only to a `def` of an `object` of the repository (objects have no subclasses): `Q.m(…)`
//! with `Q` resolving to such an object along the compiler's name lookup (locals, enclosing
//! templates, imports, package members, root packages), and `m(…)` whose binding is a member
//! of an enclosing object, an imported object member or a package object member. The
//! overload is chosen by the number of arguments; anything else stays open.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

type Res<T> = Result<T, &'static str>;

/// Members of the parents every Scala class has (AnyRef/Any/Product/Serializable).
const UNIVERSAL_MEMBERS: &[&str] = &[
    "toString", "equals", "hashCode", "getClass", "clone", "finalize", "notify", "notifyAll", "wait", "eq", "ne", "synchronized",
    "isInstanceOf", "asInstanceOf", "productArity", "productElement", "productPrefix", "productIterator", "canEqual",
    "productElementName", "productElementNames",
];
/// Parents whose members are the universal ones.
const UNIVERSAL_PARENTS: &[&str] = &["AnyRef", "Any", "Object", "Serializable", "java.io.Serializable", "scala.Serializable", "Product", "Equals"];

struct Template {
    kind: String,
    file: usize,
    /// index of the template in its file
    local: usize,
    parents: Vec<String>,
    members: HashSet<String>,
    /// the members a subclass does not have
    private: HashSet<String>,
    /// name -> (node, arity (required, total, varargs) or None)
    methods: HashMap<String, Vec<(NodeId, Option<(usize, usize, bool)>)>>,
}

struct File {
    model: Value,
    /// top-level templates of the file (precedence over imports)
    top: Vec<String>,
    /// every template of the file, by its index: a local class may share its name with another, one
    /// without a name has none
    templates: Vec<Template>,
}

struct Index {
    files: Vec<File>,
    /// FQN -> template (objects and package objects)
    objects: HashMap<String, Template>,
    /// FQN -> template (classes, traits, enums)
    classes: HashMap<String, Template>,
    packages: HashSet<String>,
    roots: HashSet<String>,
    /// abstract defs (implemented elsewhere in the linearization)
    abstract_defs: HashSet<NodeId>,
    /// qualified names of the type members (Type nodes): they shadow a supertype name
    type_aliases: HashSet<String>,
    /// simple name of each duplicated FQN (variants in several source sets) -> the member
    /// names of all its variants
    variant_members: HashMap<String, HashSet<String>>,
}

/// one element of a template's linearization (Scala spec 5.1.2), the template itself excluded.
enum Lin<'a> {
    Repo(&'a Template),
    /// a parent outside the repository (its own linearization is unknown)
    External,
    /// AnyRef/Any/Product/Serializable: only the universal members
    Universal,
}

#[derive(Clone, PartialEq, Debug)]
enum Target {
    Object(String),
    Package(String),
}

/// `import p.{name => _, _}`: the wildcard does not bring the name.
fn hides(scope: &Value, wildcard: &Value, name: &str) -> bool {
    scope["hidden"].as_array().into_iter().flatten().any(|h| h[0].as_str() == Some(name) && h[1] == *wildcard)
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_owned() } else { format!("{a}.{b}") }
}

/// The context of a site: its file, import scope, visible packages and template.
struct Ctx<'a> {
    file: usize,
    scope: usize,
    packages: Vec<String>,
    template: Option<usize>,
    index: &'a Index,
}

impl<'a> Ctx<'a> {
    fn model(&self) -> &Value {
        &self.index.files[self.file].model
    }

    fn template_value(&self, t: usize) -> &Value {
        &self.model()["templates"][t]
    }

    /// The enclosing templates, innermost first (their FQNs and kinds).
    fn enclosing(&self) -> Vec<(String, String, usize)> {
        let mut out = Vec::new();
        let mut cur = self.template;
        while let Some(t) = cur {
            let v = self.template_value(t);
            out.push((v["name"].as_str().unwrap_or("").to_owned(), v["kind"].as_str().unwrap_or("").to_owned(), t));
            cur = v["outer"].as_u64().map(|x| x as usize);
        }
        out
    }

    fn template_info(&self, fqn: &str, kind: &str, local: usize) -> Option<&Template> {
        let known = if kind == "object" || kind == "package" { self.index.objects.get(fqn) } else { self.index.classes.get(fqn) };
        known.filter(|t| t.file == self.file && t.local == local).or_else(|| self.index.files[self.file].templates.get(local))
    }

    /// A parent that is not in the repository, near or far, is of a library that is known to declare the name there.
    fn outside_declares(&self, t: &Template, name: &str, depth: usize) -> bool {
        depth < 16 && t.parents.iter().filter(|p| !UNIVERSAL_PARENTS.contains(&p.as_str())).any(|parent| {
            let tv = &self.index.files[t.file].model["templates"][t.local];
            let packages = tv["packages"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
            let ctx = Ctx { file: t.file, scope: tv["imports"].as_u64().unwrap_or(0) as usize, packages, template: tv["outer"].as_u64().map(|x| x as usize), index: self.index };
            match ctx.type_fqn(parent).and_then(|fqn| self.index.classes.get(&fqn).or_else(|| self.index.objects.get(&fqn))) {
                Some(p) => self.outside_declares(p, name, depth + 1),
                None => crate::outside_names::declares("scala", parent, name),
            }
        })
    }

    /// Whether `name` can be inherited by a template from its parents: Ok(false) when the
    /// parents are known not to have it.
    fn inherits(&self, t: &Template, name: &str, depth: usize) -> Res<bool> {
        if depth > 16 {
            return Err("inherited_or_external");
        }
        for parent in &t.parents {
            if UNIVERSAL_PARENTS.contains(&parent.as_str()) {
                if UNIVERSAL_MEMBERS.contains(&name) {
                    return Ok(true);
                }
                continue;
            }
            let model = &self.index.files[t.file].model;
            let tv = &model["templates"][t.local];
            let packages = model["packageSets"][tv["packages"].as_u64().unwrap_or(0) as usize]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            // the parents are resolved where the template is declared
            let ctx = Ctx { file: t.file, scope: tv["imports"].as_u64().unwrap_or(0) as usize, packages, template: tv["outer"].as_u64().map(|x| x as usize), index: self.index };
            let Some(fqn) = ctx.type_fqn(parent) else { return Err("inherited_or_external") };
            let Some(p) = self.index.classes.get(&fqn).or_else(|| self.index.objects.get(&fqn)) else { return Err("inherited_or_external") };
            if p.members.contains(name) && !p.private.contains(name) || self.inherits(p, name, depth + 1)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The context in which the parents of a template are resolved (where it is declared).
    fn declaration_ctx(index: &'a Index, t: &Template) -> Ctx<'a> {
        Self::declaration_ctx_at(index, t.file, t.local)
    }

    fn declaration_ctx_at(index: &'a Index, file: usize, local: usize) -> Ctx<'a> {
        let model = &index.files[file].model;
        let tv = &model["templates"][local];
        let packages = model["packageSets"][tv["packages"].as_u64().unwrap_or(0) as usize]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        Ctx { file, scope: tv["imports"].as_u64().unwrap_or(0) as usize, packages, template: tv["outer"].as_u64().map(|x| x as usize), index }
    }

    /// the linearization of a template without the template itself: `C extends P1 with … with Pn` is
    /// C, L(Pn), …, L(P1) where a template keeps its rightmost (last) occurrence.
    fn linearization(&self, t: &'a Template, depth: usize) -> Vec<(Option<String>, Lin<'a>)> {
        let mut out: Vec<(Option<String>, Lin<'a>)> = Vec::new();
        if depth > 16 {
            out.push((None, Lin::External));
            return out;
        }
        let pctx = Ctx::declaration_ctx(self.index, t);
        for parent in t.parents.iter().rev() {
            if UNIVERSAL_PARENTS.contains(&parent.as_str()) {
                out.push((None, Lin::Universal));
                continue;
            }
            let found = pctx.type_fqn(parent).and_then(|fqn| self.index.classes.get(&fqn).or_else(|| self.index.objects.get(&fqn)).map(|p| (fqn, p)));
            match found {
                Some((fqn, p)) => {
                    out.push((Some(fqn), Lin::Repo(p)));
                    out.extend(self.linearization(p, depth + 1));
                }
                None => out.push((None, Lin::External)),
            }
        }
        // a repository template keeps its last occurrence
        let mut seen = HashSet::new();
        let mut kept: Vec<(Option<String>, Lin<'a>)> = Vec::new();
        for (fqn, lin) in out.into_iter().rev() {
            if let Some(f) = &fqn {
                if !seen.insert(f.clone()) {
                    continue;
                }
            }
            kept.push((fqn, lin));
        }
        kept.reverse();
        kept
    }

    /// a parent type as written in an `extends` clause, resolved to a class or trait of the repository
    /// along the compiler's type lookup from where the template is declared: members of the enclosing templates (a
    /// repository parent with the name stops the lookup), the top-level templates of the file, explicit imports, then
    /// wildcard imports, the visible packages (both only without an external wildcard import in scope), a fully
    /// qualified path. None when the lookup may end outside the repository or on a type member.
    /// with an external wildcard import in scope, a type found among the wildcard
    /// imports or the visible packages is returned with `assumed` (A-SC-6: the external package does not declare a
    /// type with that repository name), never silently as proven.
    fn supertype_fqn(&self, text: &str) -> Option<(String, bool)> {
        let assumed = std::cell::Cell::new(false);
        self.supertype_lookup(text, &assumed).map(|fqn| (fqn, assumed.get()))
    }

    fn supertype_lookup(&self, text: &str, assumed: &std::cell::Cell<bool>) -> Option<String> {
        let segments: Vec<&str> = text.split('.').collect();
        let first = segments[0];
        let rest = |base: String| -> Option<String> {
            let mut fqn = base;
            for seg in &segments[1..] {
                fqn = join(&fqn, seg);
            }
            self.index.classes.contains_key(&fqn).then_some(fqn)
        };
        for (fqn, kind, local) in self.enclosing() {
            // a class without a name declares no type of the repository
            let member = if kind == "anonymous" { String::new() } else { join(&fqn, first) };
            if self.index.type_aliases.contains(&member) {
                return None;
            }
            if self.index.classes.contains_key(&member) || self.index.objects.contains_key(&member) {
                return rest(member);
            }
            let Some(t) = self.template_info(&fqn, &kind, local) else { continue };
            if t.members.contains(first) {
                return None; // a member that is not a repository template (or a duplicated one)
            }
            if !matches!(self.inherits(t, first, 0), Ok(false) | Err(_)) {
                return None;
            }
        }
        let package_member = |p: &str| -> Option<String> {
            let c = join(p, first);
            if self.index.type_aliases.contains(&c) {
                return Some(String::new());
            }
            (self.index.classes.contains_key(&c) || self.index.objects.contains_key(&c)).then_some(c)
        };
        // top-level templates of the same file
        if self.index.files[self.file].top.iter().any(|t| t.rsplit('.').next() == Some(first)) {
            for p in self.packages.iter().rev() {
                if let Some(c) = package_member(p) {
                    return if c.is_empty() { None } else { rest(c) };
                }
            }
        }
        // explicit imports, innermost scope first
        for scope in self.scope_chain() {
            let s = &self.model()["scopes"][scope];
            for e in s["explicit"].as_array().into_iter().flatten() {
                if e[0].as_str() == Some(first) {
                    return self.import_path(e[1].as_str().unwrap_or("")).and_then(rest);
                }
            }
        }
        let external = self.external_wildcard();
        // wildcard imports, innermost scope first
        for scope in self.scope_chain() {
            let s = &self.model()["scopes"][scope];
            let mut found: Vec<String> = Vec::new();
            for w in s["wildcards"].as_array().into_iter().flatten().filter(|w| !hides(s, w, first)) {
                if let Some(base) = self.import_path(w.as_str().unwrap_or("")) {
                    let c = join(&base, first);
                    if self.index.type_aliases.contains(&c) {
                        return None;
                    }
                    if (self.index.classes.contains_key(&c) || self.index.objects.contains_key(&c)) && !found.contains(&c) {
                        found.push(c);
                    }
                }
            }
            match found.len() {
                0 => {}
                1 => {
                    assumed.set(external);
                    return rest(found.pop().unwrap());
                }
                _ => return None,
            }
        }
        // members of the visible packages (other files), innermost first
        for p in self.packages.iter().rev() {
            if let Some(c) = package_member(p) {
                assumed.set(external);
                return if c.is_empty() { None } else { rest(c) };
            }
        }
        if segments.len() > 1 && self.index.roots.contains(first) {
            return rest(first.to_owned());
        }
        None
    }

    /// A type name as written in an `extends` clause, resolved like a qualifier (classes).
    fn type_fqn(&self, text: &str) -> Option<String> {
        let segments: Vec<&str> = text.split('.').collect();
        let first = segments[0];
        let mut candidates = Vec::new();
        for scope in self.scope_chain() {
            let s = &self.model()["scopes"][scope];
            for e in s["explicit"].as_array().into_iter().flatten() {
                if e[0].as_str() == Some(first) {
                    candidates.push(self.import_path(e[1].as_str().unwrap_or("")));
                }
            }
            if !candidates.is_empty() {
                break;
            }
        }
        if candidates.is_empty() {
            for p in self.packages.iter().rev() {
                let c = join(p, first);
                if self.index.classes.contains_key(&c) || self.index.objects.contains_key(&c) {
                    candidates.push(Some(c));
                    break;
                }
            }
        }
        let base = candidates.into_iter().flatten().next()?;
        let mut fqn = base;
        for seg in &segments[1..] {
            fqn = join(&fqn, seg);
        }
        Some(fqn)
    }

    /// whether an explicit (or renamed) import of the scope chain binds `name`.
    fn explicitly_imported(&self, name: &str) -> bool {
        self.scope_chain().iter().any(|&scope| self.model()["scopes"][scope]["explicit"].as_array().into_iter().flatten().any(|e| e[0].as_str() == Some(name)))
    }

    fn scope_chain(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut cur = Some(self.scope);
        while let Some(s) = cur {
            out.push(s);
            cur = self.model()["scopes"][s]["parent"].as_u64().map(|x| x as usize);
        }
        out
    }

    /// An import path resolved like an expression: its first segment from the visible
    /// packages (innermost first), else from the root.
    fn import_path(&self, path: &str) -> Option<String> {
        let first = path.split('.').next().unwrap_or("");
        for p in self.packages.iter().rev() {
            let c = join(p, first);
            if self.index.packages.contains(&c) || self.index.objects.contains_key(&c) || self.index.classes.contains_key(&c) {
                let rest = &path[first.len()..];
                return Some(format!("{c}{rest}"));
            }
        }
        if self.index.roots.contains(first) {
            return Some(path.to_owned());
        }
        None
    }

    fn target_of(&self, fqn: &str) -> Option<Target> {
        if self.index.objects.get(fqn).is_some_and(|o| o.kind == "object") {
            Some(Target::Object(fqn.to_owned()))
        } else if self.index.packages.contains(fqn) {
            Some(Target::Package(fqn.to_owned()))
        } else {
            None
        }
    }

    fn external_wildcard(&self) -> bool {
        self.scope_chain().iter().any(|s| {
            self.model()["scopes"][*s]["wildcards"].as_array().into_iter().flatten().any(|w| {
                self.import_path(w.as_str().unwrap_or("")).and_then(|p| self.target_of(&p)).is_none()
            })
        })
    }

    /// The binding of the first segment of a qualifier.
    fn qualifier(&self, first: &str) -> Res<Target> {
        if first == "this" {
            return match self.enclosing().first() {
                Some((fqn, kind, _)) if kind == "object" || kind == "package" => Ok(Target::Object(fqn.clone())),
                _ => Err("dynamic_dispatch"),
            };
        }
        // enclosing templates: a member of that name, or one they may inherit
        for (fqn, kind, local) in self.enclosing() {
            let Some(t) = self.template_info(&fqn, &kind, local) else { continue };
            if t.members.contains(first) {
                return if kind == "anonymous" { None } else { self.target_of(&join(&fqn, first)) }.ok_or("member_value");
            }
            match self.inherits(t, first, 0) {
                Ok(true) => return Err("inherited_member"),
                Ok(false) => {}
                // A-SC-1: external parents do not define a member named like a repository object or package reached
                // otherwise. but for the names their library is known to have
                Err(e) if !self.explicitly_imported(first) && self.outside_declares(t, first, 0) => return Err(e),
                Err(_) => {}
            }
        }
        // top-level templates of the same file (highest precedence after locals)
        if self.index.files[self.file].top.iter().any(|t| t.rsplit('.').next() == Some(first)) {
            for p in self.packages.iter().rev() {
                if let Some(t) = self.target_of(&join(p, first)) {
                    return Ok(t);
                }
            }
        }
        // imports, innermost scope first: explicit, then wildcards
        for scope in self.scope_chain() {
            let s = &self.model()["scopes"][scope];
            for e in s["explicit"].as_array().into_iter().flatten() {
                if e[0].as_str() == Some(first) {
                    return self.import_path(e[1].as_str().unwrap_or("")).and_then(|p| self.target_of(&p)).ok_or("external");
                }
            }
            let mut found = Vec::new();
            for w in s["wildcards"].as_array().into_iter().flatten().filter(|w| !hides(s, w, first)) {
                if let Some(base) = self.import_path(w.as_str().unwrap_or("")) {
                    if let Some(t) = self.target_of(&join(&base, first)) {
                        found.push(t);
                    }
                }
            }
            match found.len() {
                0 => {}
                1 => return if self.external_wildcard() { Err("wildcard_ambiguity") } else { Ok(found.pop().unwrap()) },
                _ => return Err("ambiguous"),
            }
        }
        // members of the visible packages (other files), innermost first
        for p in self.packages.iter().rev() {
            if let Some(t) = self.target_of(&join(p, first)) {
                return if self.external_wildcard() { Err("wildcard_ambiguity") } else { Ok(t) };
            }
        }
        if self.index.roots.contains(first) {
            return Ok(Target::Package(first.to_owned()));
        }
        Err("external")
    }

    fn path(&self, path: &str) -> Res<Target> {
        let mut segments = path.split('.');
        let mut target = self.qualifier(segments.next().unwrap_or(""))?;
        for seg in segments {
            let base = match &target {
                Target::Object(o) | Target::Package(o) => o.clone(),
            };
            let next = join(&base, seg);
            target = match self.target_of(&next) {
                Some(t) => t,
                None if matches!(target, Target::Object(_)) => return Err("member_value"),
                None => return Err("external"),
            };
        }
        Ok(target)
    }
}

/// The `def` of an object compatible with the arguments of a site, among its own and its
/// inherited overloads.
fn method(ctx: &Ctx, object: &str, name: &str, args: Option<usize>, type_applied: bool) -> Res<NodeId> {
    let o = ctx.index.objects.get(object).ok_or("external")?;
    // the companion of a (case) class gets compiler-generated apply/unapply overloads
    if matches!(name, "apply" | "unapply" | "unapplySeq") && ctx.index.classes.contains_key(object) {
        return Err("synthetic_overload");
    }
    if !o.methods.contains_key(name) {
        if o.members.contains(name) {
            return Err("member_value");
        }
        // a def inherited from a repository parent
        return inherited_method(ctx, o, name, args, type_applied);
    }
    let mut defs = Vec::new();
    own_overloads(ctx, o, name, 0, &mut defs)?;
    choose(&defs, args, type_applied)
}

/// the overloads of `name` for an object that defines it: its own defs and those of its
/// repository parents (recursively). An external parent adds none (after the first definer, here the
/// object itself, external parents add no compatible overload); a parent that is a duplicated FQN whose variants have a
/// member `name` makes it ambiguous, one whose variants do not adds none. A universal member name stays open.
fn own_overloads(ctx: &Ctx, t: &Template, name: &str, depth: usize, out: &mut Vec<(NodeId, Option<(usize, usize, bool)>)>) -> Res<()> {
    if depth > 16 {
        return Err("inherited_or_external");
    }
    if let Some(defs) = t.methods.get(name) {
        out.extend(defs.iter().cloned());
    }
    for parent in &t.parents {
        if UNIVERSAL_PARENTS.contains(&parent.as_str()) {
            if UNIVERSAL_MEMBERS.contains(&name) {
                return Err("inherited_or_external");
            }
            continue;
        }
        let pctx = Ctx::declaration_ctx(ctx.index, t);
        match pctx.type_fqn(parent).and_then(|fqn| ctx.index.classes.get(&fqn).or_else(|| ctx.index.objects.get(&fqn))) {
            Some(p) => own_overloads(ctx, p, name, depth + 1, out)?,
            None => {
                let simple = parent.rsplit('.').next().unwrap_or(parent);
                if ctx.index.variant_members.get(simple).is_some_and(|m| m.contains(name)) {
                    return Err("ambiguous");
                }
            }
        }
    }
    Ok(())
}

/// the def an object (no subclasses) inherits: the first template of its linearization that defines
/// `name` must be a repository template whose def is concrete, with no external parent before it (external parents
/// after it do not override it). The overloads of the repository templates of the linearization are the candidates.
fn inherited_method(ctx: &Ctx, o: &Template, name: &str, args: Option<usize>, type_applied: bool) -> Res<NodeId> {
    let mut defs: Vec<(NodeId, Option<(usize, usize, bool)>)> = Vec::new();
    let mut definer = false;
    for (_, lin) in ctx.linearization(o, 0) {
        match lin {
            Lin::External if !definer => return Err("inherited_or_external"),
            Lin::Universal if !definer && UNIVERSAL_MEMBERS.contains(&name) => return Err("inherited_or_external"),
            Lin::External | Lin::Universal => {}
            Lin::Repo(p) => match p.methods.get(name) {
                Some(found) => {
                    if !definer && found.iter().all(|(id, _)| ctx.index.abstract_defs.contains(id)) {
                        return Err("inherited_or_external"); // implemented elsewhere
                    }
                    definer = true;
                    defs.extend(found.iter().filter(|(id, _)| !ctx.index.abstract_defs.contains(id)).cloned());
                }
                None if !definer && p.members.contains(name) => return Err("member_value"),
                None => {}
            },
        }
    }
    if !definer {
        return Err("inherited_or_external");
    }
    choose(&defs, args, type_applied)
}

/// The overload compatible with the arguments of a site.
fn choose(defs: &[(NodeId, Option<(usize, usize, bool)>)], args: Option<usize>, type_applied: bool) -> Res<NodeId> {
    let compatible: Vec<NodeId> = defs
        .iter()
        .filter(|(_, arity)| match (args, arity) {
            (Some(_), None) => true, // a parameterless def whose result is applied
            (Some(n), Some((required, total, varargs))) => *required <= n && (n <= *total || *varargs),
            (None, None) => true,
            (None, Some((0, _, _))) => true, // auto-application of `def m()`
            (None, Some(_)) => false,        // a method value, not a call
        })
        .map(|(id, _)| *id)
        .collect();
    // without arguments, an overload taking parameters may be the eta-expanded one (the
    // expected type decides); not with explicit type arguments outside an argument list (`Encoders.kryo[Int]`)
    if args.is_none() && !type_applied && defs.len() > 1 && defs.iter().any(|(_, arity)| matches!(arity, Some((_, total, varargs)) if *total > 0 || *varargs)) {
        return Err("ambiguous");
    }
    match compatible.as_slice() {
        [id] => Ok(*id),
        [] => Err("no_matching_overload"),
        _ => Err("ambiguous"),
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    let mut models: Vec<(String, Value)> = Vec::new();
    let mut methods: HashMap<(String, i64), NodeId> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    let mut template_nodes: HashMap<(String, i64), NodeId> = HashMap::new();
    let mut type_aliases: HashSet<String> = HashSet::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("scala") {
            continue;
        }
        let path = p.get_string("path").unwrap_or("").to_owned();
        if node.node_type == NodeType::CodeFile {
            if let Some(model) = p.get_string("scala_model").and_then(|m| serde_json::from_str(m).ok()) {
                models.push((path.clone(), model));
            }
        }
        if let Some(i) = p.get_int("scala_method") {
            methods.insert((path.clone(), i), id);
        }
        if let Some(i) = p.get_int("scala_template") {
            template_nodes.insert((path.clone(), i), id);
        }
        if node.node_type == NodeType::Type && p.get_string("scala_kind") == Some("type") {
            if let Some(q) = p.get_string("qualified_name") {
                type_aliases.insert(q.to_owned());
            }
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if models.is_empty() {
        return;
    }
    models.sort_by(|a, b| a.0.cmp(&b.0));
    callers.sort();
    let mut index = Index {
        files: Vec::new(),
        objects: HashMap::new(),
        classes: HashMap::new(),
        packages: HashSet::new(),
        roots: HashSet::new(),
        abstract_defs: HashSet::new(),
        type_aliases,
        variant_members: HashMap::new(),
    };
    let mut members_of: HashMap<String, HashSet<String>> = HashMap::new();
    let mut file_of: HashMap<String, usize> = HashMap::new();
    let mut ambiguous_fqn: HashSet<String> = HashSet::new();
    for (fi, (path, model)) in models.iter().enumerate() {
        file_of.insert(path.clone(), fi);
        let package = model["package"].as_str().unwrap_or("");
        let mut prefix = String::new();
        for seg in package.split('.').filter(|s| !s.is_empty()) {
            prefix = join(&prefix, seg);
            index.packages.insert(prefix.clone());
        }
        if let Some(root) = package.split('.').next().filter(|s| !s.is_empty()) {
            index.roots.insert(root.to_owned());
        }
        for set in model["packageSets"].as_array().into_iter().flatten() {
            for p in set.as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                index.packages.insert(p.to_owned());
            }
        }
        let templates = model["templates"].as_array().cloned().unwrap_or_default();
        let mut top = Vec::new();
        let mut own = Vec::new();
        for (ti, t) in templates.iter().enumerate() {
            let fqn = t["name"].as_str().unwrap_or("").to_owned();
            let kind = t["kind"].as_str().unwrap_or("class").to_owned();
            let names = |key: &str| -> Vec<String> { t[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect() };
            let template = || Template { kind: kind.clone(), file: fi, local: ti, parents: names("parents"), members: names("members").into_iter().collect(), private: names("private").into_iter().collect(), methods: HashMap::new() };
            own.push(template());
            if kind == "anonymous" {
                continue;
            }
            if t["outer"].is_null() {
                top.push(fqn.clone());
            }
            let info = template();
            members_of.entry(fqn.clone()).or_default().extend(info.members.iter().cloned());
            let table = if kind == "object" || kind == "package" { &mut index.objects } else { &mut index.classes };
            if table.insert(fqn.clone(), info).is_some() {
                ambiguous_fqn.insert(fqn); // defined twice (variants of the same source tree)
            }
        }
        for (mi, m) in model["methods"].as_array().into_iter().flatten().enumerate() {
            let t = &templates[m["template"].as_u64().unwrap_or(0) as usize];
            let fqn = t["name"].as_str().unwrap_or("");
            let kind = t["kind"].as_str().unwrap_or("");
            let Some(&id) = methods.get(&(path.clone(), mi as i64)) else { continue };
            if m["is_abstract"].as_bool().unwrap_or(false) {
                index.abstract_defs.insert(id);
            }
            let arity = m["arity"].as_array().map(|a| (a[0].as_u64().unwrap_or(0) as usize, a[1].as_u64().unwrap_or(0) as usize, a[2].as_bool().unwrap_or(false)));
            let table = if kind == "object" || kind == "package" { &mut index.objects } else { &mut index.classes };
            if let Some(info) = table.get_mut(fqn).filter(|i| i.file == fi) {
                info.methods.entry(m["name"].as_str().unwrap_or("").to_owned()).or_default().push((id, arity));
            }
        }
        index.files.push(File { model: model.clone(), top, templates: own });
    }
    for fqn in &ambiguous_fqn {
        index.objects.remove(fqn);
        index.classes.remove(fqn);
        let simple = fqn.rsplit('.').next().unwrap_or(fqn).to_owned();
        index.variant_members.entry(simple).or_default().extend(members_of.get(fqn).into_iter().flatten().cloned());
    }
    supertype_edges(graph, &index, &models, &template_nodes);
    annotation_edges(graph, &index, &models, &template_nodes);

    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let Some(&fi) = file_of.get(&path) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("scala_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let packages: Vec<String> = index.files[fi].model["packageSets"][site["packages"].as_u64().unwrap_or(0) as usize]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            let ctx = Ctx { file: fi, scope: site["imports"].as_u64().unwrap_or(0) as usize, packages, template: site["template"].as_u64().map(|x| x as usize), index: &index };
            let (callee, resolver) = match resolve_site(&ctx, &site) {
                Ok(found) => found,
                Err(reason) => {
                    site["reason"] = reason.into();
                    remaining.push(site);
                    continue;
                }
            };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver.trim_end_matches("_v1"))
                .with("is_direct", "true")
                .with("call_site_callee", site["rawCallee"].as_str().unwrap_or("").to_owned())
                .with("call_site_kind", site["kind"].as_str().unwrap_or("").to_owned())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            if let Some(q) = site["qualifier"].as_str() {
                props = props.with("call_site_qualifier", q.to_owned());
            }
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
        }
        if !changed {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).fold(Vec::new(), |mut acc, n| {
            if !acc.contains(&n) {
                acc.push(n);
            }
            acc
        });
        let mut props = node.properties.clone();
        if remaining.is_empty() {
            props = props.with("unresolved_call_sites", "[]".to_owned()).with("unresolved_calls", Vec::<String>::new());
        } else {
            props = props.with("unresolved_calls", names).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        }
        let _ = graph.update_node_properties(caller, props);
    }
}

/// each parent of a template that resolves to a unique class or trait of the
/// repository gives an edge: toward a trait `Implements`, toward a class `Extends`. Idempotent (an existing edge of the
/// same kind is kept); external, ambiguous or shadowable parents give none.
fn supertype_edges(graph: &mut CodeGraph, index: &Index, models: &[(String, Value)], template_nodes: &HashMap<(String, i64), NodeId>) {
    let mut edges: Vec<(NodeId, NodeId, EdgeType, bool)> = Vec::new();
    for (fi, (path, _)) in models.iter().enumerate() {
        let Some(templates) = index.files[fi].model["templates"].as_array() else { continue };
        for (ti, tv) in templates.iter().enumerate() {
            let fqn = tv["name"].as_str().unwrap_or("");
            let kind = tv["kind"].as_str().unwrap_or("");
            if kind == "anonymous" {
                continue;
            }
            let table = if kind == "object" || kind == "package" { &index.objects } else { &index.classes };
            // a duplicated template (variants of one FQN in several source sets,
            // removed from the index) is still the source of its own edges, resolved from its own declaration; the
            // synthetic top-level object has no node
            let parents: Vec<String> = match table.get(fqn) {
                Some(t) if t.file == fi && t.local == ti => t.parents.clone(),
                Some(_) => continue,
                None => tv["parents"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            };
            let Some(&source) = template_nodes.get(&(path.clone(), ti as i64)) else { continue };
            let ctx = Ctx::declaration_ctx_at(index, fi, ti);
            for parent in &parents {
                if parent == "?" || UNIVERSAL_PARENTS.contains(&parent.as_str()) {
                    continue;
                }
                let Some((target_fqn, assumed)) = ctx.supertype_fqn(parent) else { continue };
                let Some(p) = index.classes.get(&target_fqn) else { continue };
                if !matches!(p.kind.as_str(), "class" | "trait") {
                    continue;
                }
                let Some(&target) = template_nodes.get(&(models[p.file].0.clone(), p.local as i64)) else { continue };
                if target == source {
                    continue;
                }
                let edge = if p.kind == "trait" { EdgeType::Implements } else { EdgeType::Extends };
                edges.push((source, target, edge, assumed));
            }
        }
    }
    for (source, target, edge, assumed) in edges {
        let exists = graph.get_edges_between(source, target).unwrap_or_default().into_iter().any(|e| graph.get_edge(e).is_ok_and(|e| e.edge_type == edge));
        if exists {
            continue;
        }
        let mut props = PropertyMap::new().with("resolved_by", "scala_supertype");
        props = if assumed {
            props.with("resolver", "scala_supertype_assumed_v1").with("assumption", "A-SC-6")
        } else {
            props.with("resolver", "scala_supertype_v1")
        };
        let _ = graph.add_edge(source, target, edge, props);
    }
}

/// Scala: every annotation use
/// (`annotation_uses` of a template or method) is resolved as a type from the declaration's imports and packages
/// (outside the template for its own annotations, inside it for members): a repository class gives `References`
/// owner → it (`scala_annotation_v1`). Recomputed on every pass.
fn annotation_edges(graph: &mut CodeGraph, index: &Index, models: &[(String, Value)], template_nodes: &HashMap<(String, i64), NodeId>) {
    const RESOLVER: &str = "scala_annotation_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let file_of: HashMap<&str, usize> = models.iter().enumerate().map(|(fi, (path, _))| (path.as_str(), fi)).collect();
    let owners: Vec<(NodeId, usize, usize, bool, String)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("scala"))
        .filter_map(|(id, n)| {
            let fi = *file_of.get(n.properties.get_string("path")?)?;
            let raw = n.properties.get_string("annotation_uses")?.to_owned();
            if let Some(t) = n.properties.get_int("scala_template") {
                return Some((id, fi, t as usize, false, raw));
            }
            let m = n.properties.get_int("scala_method")? as usize;
            let t = index.files[fi].model["methods"][m]["template"].as_u64()? as usize;
            Some((id, fi, t, true, raw))
        })
        .collect();
    let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
    for (owner, fi, local, member, raw) in owners {
        let tv = &index.files[fi].model["templates"][local];
        let fqn = tv["name"].as_str().unwrap_or("");
        let kind = tv["kind"].as_str().unwrap_or("");
        let table = if kind == "object" || kind == "package" { &index.objects } else { &index.classes };
        let Some(t) = table.get(fqn).filter(|t| t.file == fi && t.local == local) else { continue };
        let mut ctx = Ctx::declaration_ctx(index, t);
        if member {
            ctx.template = Some(local);
        }
        for u in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let text = text.trim().trim_start_matches('@');
            let name: String = text[..text.find(['(', '[']).unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect();
            if name.is_empty() {
                continue;
            }
            let Some(target_fqn) = ctx.type_fqn(&name) else { continue };
            let Some(p) = index.classes.get(&target_fqn) else { continue };
            let Some(&target) = template_nodes.get(&(models[p.file].0.clone(), p.local as i64)) else { continue };
            if target != owner {
                edges.entry((owner, target)).or_insert_with(|| (name.clone(), Default::default())).1.insert(element.to_owned());
            }
        }
    }
    for ((from, to), (name, elements)) in edges {
        let props = PropertyMap::new()
            .with("resolver", RESOLVER)
            .with("resolved_by", RESOLVER)
            .with("resolution_status", "resolved_static")
            .with("binding", name)
            .with("annotated_elements", elements.into_iter().collect::<Vec<String>>());
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

fn resolve_site(ctx: &Ctx, site: &Value) -> Res<(NodeId, &'static str)> {
    // a construction is decided by the common type flow (types, not terms)
    if site["kind"].as_str() == Some("new") {
        return Err("constructor");
    }
    if site["local"].as_bool().unwrap_or(false) {
        return Err("local_binding");
    }
    // a member of an expression's (not inferred) type
    if site["exprReceiver"].as_bool().unwrap_or(false) {
        return Err("dynamic_dispatch");
    }
    let name = site["rawCallee"].as_str().unwrap_or("");
    let args = site["args"].as_u64().map(|n| n as usize);
    // `Q.x = e` calls `x_=`
    let assigned = site["assigned"].as_bool() == Some(true);
    let setter = format!("{name}_=");
    let (name, args) = if assigned { (setter.as_str(), Some(1)) } else { (name, args) };
    let type_applied = site["typeApplied"].as_bool().unwrap_or(false);
    if let Some(q) = site["qualifier"].as_str() {
        if q == "super" || q.starts_with("super.") {
            return Err("dynamic_dispatch");
        }
        return match ctx.path(q)? {
            Target::Object(o) => method(ctx, &o, name, args, type_applied).map(|id| (id, "scala_object_v1")),
            Target::Package(p) => {
                // a member of a package: its package object
                method(ctx, &join(&p, "package"), name, args, type_applied).map(|id| (id, "scala_object_v1")).map_err(|_| "external")
            }
        };
    }
    // the first enclosing template that defines or may inherit the name decides
    for (fqn, kind, local) in ctx.enclosing() {
        let Some(t) = ctx.template_info(&fqn, &kind, local) else { continue };
        if t.members.contains(name) {
            // objects and package objects have no subclasses
            return if kind == "object" || kind == "package" { method(ctx, &fqn, name, args, type_applied).map(|id| (id, "scala_object_v1")) } else { Err("dynamic_dispatch") };
        }
        let object = kind == "object" || kind == "package";
        match ctx.inherits(t, name, 0) {
            Ok(false) => {}
            // an object's def inherited from its repository parents
            Ok(true) if object => return inherited_method(ctx, t, name, args, type_applied).map(|id| (id, "scala_object_v1")),
            Ok(true) => return Err("dynamic_dispatch"),
            Err(e) => {
                if object {
                    match inherited_method(ctx, t, name, args, type_applied) {
                        Ok(id) => return Ok((id, "scala_object_v1")),
                        Err("inherited_or_external") => {}
                        Err(other) => return Err(other),
                    }
                }
                // an explicitly imported name, when no repository parent has the member, is the binding
                // (A-SC-1: the external parents do not define it)
                let repository_member = ctx.linearization(t, 0).iter().any(|(_, l)| matches!(l, Lin::Repo(p) if p.members.contains(name)));
                if !repository_member && ctx.explicitly_imported(name) {
                    continue;
                }
                return Err(e);
            }
        }
    }
    // imported object members and package objects
    for scope in ctx.scope_chain() {
        let s = &ctx.model()["scopes"][scope];
        for e in s["explicit"].as_array().into_iter().flatten() {
            if e[0].as_str() == Some(name) {
                let full = ctx.import_path(e[1].as_str().unwrap_or("")).ok_or("external")?;
                let (owner, member) = full.rsplit_once('.').ok_or("external")?;
                let owner = ctx.target_of(owner).ok_or("external")?;
                let object = match owner {
                    Target::Object(o) => o,
                    Target::Package(p) => join(&p, "package"),
                };
                return method(ctx, &object, member, args, type_applied).map(|id| (id, "scala_object_v1"));
            }
        }
        let mut found = Vec::new();
        for w in s["wildcards"].as_array().into_iter().flatten().filter(|w| !hides(s, w, name)) {
            if let Some(base) = ctx.import_path(w.as_str().unwrap_or("")) {
                let object = match ctx.target_of(&base) {
                    Some(Target::Object(o)) => o,
                    Some(Target::Package(p)) => join(&p, "package"),
                    None => continue,
                };
                if ctx.index.objects.get(&object).is_some_and(|o| o.members.contains(name)) {
                    found.push(object);
                }
            }
        }
        match found.len() {
            0 => {}
            1 => {
                if ctx.external_wildcard() {
                    return Err("wildcard_ambiguity");
                }
                return method(ctx, &found[0], name, args, type_applied).map(|id| (id, "scala_object_v1"));
            }
            _ => return Err("ambiguous"),
        }
    }
    for p in ctx.packages.iter().rev() {
        let object = join(p, "package");
        if ctx.index.objects.get(&object).is_some_and(|o| o.members.contains(name)) {
            if ctx.external_wildcard() {
                return Err("wildcard_ambiguity");
            }
            return method(ctx, &object, name, args, type_applied).map(|id| (id, "scala_package_v1"));
        }
    }
    Err("external")
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Ruby call sites resolved only
//! where the receiver is a known module object: a constant (looked up along the lexical
//! nesting, the ancestors of the innermost scope, then the top level), `self` in a class or
//! module body, or `self` in a singleton method of a module. Its method is the only
//! definition in the repository on its singleton class, its extended modules or (classes)
//! its superclasses; `C.new` reaches `initialize` through the instance ancestors. Anything
//! defined at run time, overridable by a subclass or shadowed by a prepend stays open.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

type Res<T> = Result<T, &'static str>;

#[derive(Default)]
struct Module {
    kind: String,
    /// (superclass text, lexical chain of the class line)
    superclass: Vec<(String, Vec<String>)>,
    /// (text, chain of the body)
    includes: Vec<(String, Vec<String>)>,
    extends: Vec<(String, Vec<String>)>,
    prepends: usize,
    extend_self: bool,
    dynamic: HashSet<String>,
    dynamic_singleton: HashSet<String>,
    dynamic_any: bool,
    method_missing: bool,
    singleton_prepend: bool,
    conditional: bool,
    decls: usize,
    /// name -> (node, conditional)
    singleton: HashMap<String, Vec<(NodeId, bool)>>,
    instance: HashMap<String, Vec<(NodeId, bool)>>,
}

struct Alias {
    target: Option<String>,
    chain: Vec<String>,
    conditional: bool,
}

struct Index {
    modules: HashMap<String, Module>,
    /// constants assigned (FQN -> assignments)
    constants: HashMap<String, Vec<Alias>>,
    /// (module, constant) -> constant found in its ancestors (None while being computed)
    ancestors: std::cell::RefCell<HashMap<(String, String), Option<Res<Option<String>>>>>,
    /// module -> the modules whose superclass or included module it is (proven constants)
    children: HashMap<String, Vec<String>>,
    /// modules extended, prepended or mixed in dynamically somewhere in the repository
    mixed: HashSet<String>,
}

fn join(scope: &str, name: &str) -> String {
    if scope.is_empty() { name.to_owned() } else { format!("{scope}::{name}") }
}

impl Index {
    fn defined(&self, fqn: &str) -> bool {
        self.modules.contains_key(fqn) || self.constants.contains_key(fqn)
    }

    /// Ruby's constant lookup of `text` from a lexical chain (innermost first).
    /// An ancestor that is not in the repository, near or far, is known to have the constant.
    fn outside_declares(&self, module: &str, name: &str) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![module.to_owned()];
        while let Some(of) = stack.pop() {
            let Some(m) = self.modules.get(&of).filter(|_| seen.insert(of.clone())) else { continue };
            for (text, chain) in m.includes.iter().chain(m.superclass.iter()) {
                // an ancestor by its name in the scopes around: the lookup of a constant asks this one, not the reverse
                let absolute = text.trim_start_matches("::");
                let found = chain.iter().filter(|_| !text.starts_with("::")).map(|scope| join(scope, text)).find(|c| self.modules.contains_key(c)).or_else(|| self.modules.contains_key(absolute).then(|| absolute.to_owned()));
                match found {
                    Some(parent) => stack.push(parent),
                    None if crate::outside_names::declares("ruby", text, name) => return true,
                    None => {}
                }
            }
        }
        false
    }

    fn constant(&self, text: &str, chain: &[String], depth: usize) -> Res<String> {
        if depth > 16 {
            return Err("unresolved_constant");
        }
        let absolute = text.starts_with("::");
        let mut segments = text.trim_start_matches("::").split("::");
        let first = segments.next().unwrap_or("");
        let mut base = None;
        if !absolute {
            for scope in chain {
                let candidate = join(scope, first);
                if self.defined(&candidate) {
                    base = Some(candidate);
                    break;
                }
            }
            if base.is_none() {
                // ancestors of the innermost scope (superclasses and included modules); an
                // ancestor outside the repository does not define a constant named like a
                // top-level constant of the repository (A-RB-2)
                if let Some(inner) = chain.first() {
                    match self.in_ancestors(inner, first, depth) {
                        Ok(found) => base = found,
                        // but for the constants its library is known to have
                        Err(_) if self.defined(first) && !self.outside_declares(inner, first) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        let mut fqn = match base {
            Some(b) => b,
            None if self.defined(first) => first.to_owned(),
            None => return Err("external"),
        };
        fqn = self.follow(&fqn, depth)?;
        for seg in segments {
            let next = join(&fqn, seg);
            if !self.defined(&next) {
                return Err("external");
            }
            fqn = self.follow(&next, depth)?;
        }
        Ok(fqn)
    }

    /// A constant that is an alias of a module resolves to it; a value is not a receiver.
    fn follow(&self, fqn: &str, depth: usize) -> Res<String> {
        let Some(assignments) = self.constants.get(fqn) else { return Ok(fqn.to_owned()) };
        if self.modules.contains_key(fqn) || assignments.len() != 1 || assignments[0].conditional {
            return Err("conditional_constant");
        }
        match &assignments[0].target {
            Some(t) => self.constant(t, &assignments[0].chain, depth + 1),
            None => Err("constant_value"),
        }
    }

    fn in_ancestors(&self, module: &str, name: &str, depth: usize) -> Res<Option<String>> {
        let key = (module.to_owned(), name.to_owned());
        match self.ancestors.borrow().get(&key) {
            Some(Some(done)) => return done.clone(),
            Some(None) => return Err("unresolved_constant"), // a cycle of ancestors
            None => {}
        }
        self.ancestors.borrow_mut().insert(key.clone(), None);
        let result = self.in_ancestors_uncached(module, name, depth);
        self.ancestors.borrow_mut().insert(key, Some(result.clone()));
        result
    }

    fn in_ancestors_uncached(&self, module: &str, name: &str, depth: usize) -> Res<Option<String>> {
        let Some(m) = self.modules.get(module) else { return Ok(None) };
        let mut found = None;
        for (text, chain) in m.includes.iter().chain(m.superclass.iter()) {
            if text == "?" {
                return Err("unresolved_constant");
            }
            let ancestor = self.constant(text, chain, depth + 1).map_err(|_| "unresolved_constant")?;
            let candidate = join(&ancestor, name);
            if self.defined(&candidate) {
                if found.as_ref().is_some_and(|f| f != &candidate) {
                    return Err("ambiguous");
                }
                found = Some(candidate);
            } else if let Some(deeper) = self.in_ancestors(&ancestor, name, depth + 1)? {
                found = Some(deeper);
            }
        }
        Ok(found)
    }

    fn one(defs: Option<&Vec<(NodeId, bool)>>) -> Option<Res<NodeId>> {
        match defs.map(Vec::as_slice) {
            None | Some([]) => None,
            Some([(id, false)]) => Some(Ok(*id)),
            Some([(_, true)]) => Some(Err("conditional_definition")),
            Some(_) => Some(Err("ambiguous")),
        }
    }

    fn guard(m: &Module, name: &str) -> Res<()> {
        if m.dynamic.contains(name) || m.dynamic_any {
            return Err("dynamic_definition");
        }
        Ok(())
    }

    /// a conditional reopening of the module (`begin … module M … rescue`) decides
    /// only past the module's own methods (its `def`s are recorded one by one with their own conditionality: a
    /// conditional redefinition makes the name ambiguous or conditional there); the ancestors it may add are unproven.
    fn past_own(m: &Module) -> Res<()> {
        if m.conditional {
            return Err("conditional_definition");
        }
        Ok(())
    }

    /// A method called on the module object `fqn` (its singleton class ancestry).
    fn singleton(&self, fqn: &str, name: &str, depth: usize) -> Res<NodeId> {
        if depth > 32 {
            return Err("inherited_or_external");
        }
        let m = self.modules.get(fqn).ok_or("external")?;
        if m.singleton_prepend {
            return Err("dynamic_definition");
        }
        Self::guard(m, name)?;
        if m.dynamic_singleton.contains(name) {
            return Err("dynamic_definition");
        }
        if let Some(found) = Self::one(m.singleton.get(name)) {
            return found;
        }
        Self::past_own(m)?;
        let mut hits = Vec::new();
        for (text, chain) in &m.extends {
            let e = self.constant(text, chain, 0).map_err(|_| "inherited_or_external")?;
            match self.instance(&e, name, depth + 1) {
                Ok(id) => hits.push(id),
                Err("external") => {}
                Err(other) => return Err(other),
            }
        }
        if m.extend_self {
            match self.instance(fqn, name, depth + 1) {
                Ok(id) => hits.push(id),
                Err("external") => {}
                Err(other) => return Err(other),
            }
        }
        match hits.as_slice() {
            [id] => return Ok(*id),
            [_, _, ..] => return Err("ambiguous"),
            [] => {}
        }
        if m.kind == "class" {
            if let Some(parent) = self.superclass(m)? {
                return self.singleton(&parent, name, depth + 1);
            }
        }
        Err(if m.method_missing { "dynamic_definition" } else { "external" })
    }

    /// The superclass of a class: None for Object (no superclass written).
    fn superclass(&self, m: &Module) -> Res<Option<String>> {
        let distinct: HashSet<&String> = m.superclass.iter().map(|(t, _)| t).collect();
        match m.superclass.first() {
            None => Ok(None),
            Some(_) if distinct.len() > 1 => Err("ambiguous"),
            Some((t, _)) if t == "?" => Err("inherited_or_external"),
            Some((t, chain)) => self.constant(t, chain, 0).map(Some).map_err(|_| "inherited_or_external"),
        }
    }

    /// the modules below `fqn` (subclasses, includers and theirs).
    fn descendants(&self, fqn: &str) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut todo = vec![fqn.to_owned()];
        while let Some(m) = todo.pop() {
            for c in self.children.get(&m).into_iter().flatten() {
                if c != fqn && seen.insert(c.clone()) {
                    todo.push(c.clone());
                }
            }
        }
        let mut out: Vec<String> = seen.into_iter().collect();
        out.sort();
        out
    }

    /// `m` / `self.m` in an instance method of `fqn`: its instance method `m` when the class has no
    /// `method_missing`, prepend or run-time definition of `m` and every module below it in the repository reaches the
    /// same method (none redefines it).
    fn self_instance(&self, fqn: &str, name: &str) -> Res<NodeId> {
        let m = self.modules.get(fqn).ok_or("external")?;
        if m.method_missing {
            return Err("dynamic_definition");
        }
        let target = self.instance(fqn, name, 0)?;
        for d in self.descendants(fqn) {
            match self.instance(&d, name, 0) {
                Ok(id) if id == target => {}
                _ => return Err("overridden_in_subclass"),
            }
        }
        Ok(target)
    }

    /// `m` / `self.m` in an instance method of the module `fqn`: `instance(fqn, m)` when
    /// the module (and every module that includes it) is never extended, prepended or mixed in dynamically, every
    /// module below it in the repository reaches the same method and, when `self` may be the module itself (`extend
    /// self`, a `module_function` caller), so does its singleton class.
    fn module_self(&self, fqn: &str, name: &str, self_may_be_module: bool) -> Res<NodeId> {
        let m = self.modules.get(fqn).ok_or("external")?;
        if m.method_missing {
            return Err("dynamic_definition");
        }
        let descendants = self.descendants(fqn);
        if self.mixed.contains(fqn) || descendants.iter().any(|d| self.mixed.contains(d)) {
            return Err("overridable");
        }
        let target = match self.instance(fqn, name, 0) {
            Ok(id) => id,
            // only the includers define it: a template method
            Err(e) => return Err(if descendants.iter().any(|d| self.instance(d, name, 0).is_ok()) { "overridable" } else { e }),
        };
        for d in &descendants {
            match self.instance(d, name, 0) {
                Ok(id) if id == target => {}
                _ => return Err("overridable"),
            }
        }
        if (m.extend_self || self_may_be_module) && self.singleton(fqn, name, 0) != Ok(target) {
            return Err("overridable");
        }
        Ok(target)
    }

    /// An instance method of `fqn` (prepends, own, included modules, superclasses).
    fn instance(&self, fqn: &str, name: &str, depth: usize) -> Res<NodeId> {
        if depth > 32 {
            return Err("inherited_or_external");
        }
        let m = self.modules.get(fqn).ok_or("inherited_or_external")?;
        if m.prepends > 0 {
            return Err("dynamic_definition");
        }
        Self::guard(m, name)?;
        if let Some(found) = Self::one(m.instance.get(name)) {
            return found;
        }
        Self::past_own(m)?;
        let mut hits = Vec::new();
        for (text, chain) in &m.includes {
            let e = self.constant(text, chain, 0).map_err(|_| "inherited_or_external")?;
            match self.instance(&e, name, depth + 1) {
                Ok(id) => hits.push(id),
                Err("external") => {}
                Err(other) => return Err(other),
            }
        }
        match hits.as_slice() {
            [id] => return Ok(*id),
            [_, _, ..] => return Err("ambiguous"),
            [] => {}
        }
        if m.kind == "class" {
            if let Some(parent) = self.superclass(m)? {
                return self.instance(&parent, name, depth + 1);
            }
        }
        Err(if m.method_missing { "dynamic_definition" } else { "external" })
    }
}

/// What the declarations of the repository say, before any site is read.
struct Built {
    files: Vec<(String, Value)>,
    methods: HashMap<(String, i64), NodeId>,
    decl_nodes: HashMap<(String, i64), NodeId>,
    callers: Vec<NodeId>,
    /// path -> the qualified name of each declaration
    fqns: HashMap<String, Vec<Option<String>>>,
    index: Index,
    /// the modules changed from outside their body
    applied: HashMap<String, Applied>,
}

/// what code outside the body of a class or module does to it (`C.prepend(M)`, `C.class_eval { … }`).
#[derive(Default)]
pub(crate) struct Applied {
    /// any instance method may be another one
    any: bool,
    /// any method of the class itself may be another one
    singleton: bool,
    names: HashSet<String>,
    singleton_names: HashSet<String>,
    /// a module is included: what the class does not write may come from it
    pub(crate) includes: bool,
}

impl Applied {
    pub(crate) fn changes(&self, name: &str, statics: bool) -> bool {
        if statics { self.singleton || self.singleton_names.contains(name) } else { self.any || self.names.contains(name) }
    }
}

/// The classes and modules of the repository that code outside their body changes, by qualified name.
pub(crate) fn applied(graph: &CodeGraph) -> HashMap<String, Applied> {
    build(graph).map(|b| b.applied).unwrap_or_default()
}

/// The qualified names around a declaration, innermost first.
fn chain_of(fqns: &HashMap<String, Vec<Option<String>>>, path: &str, decls: &[Value], start: Option<usize>) -> Vec<String> {
    let names = &fqns[path];
    let mut out = Vec::new();
    let mut cur = start;
    while let Some(c) = cur {
        if let Some(n) = &names[c] {
            out.push(n.clone());
        }
        cur = decls[c]["outer"].as_u64().map(|x| x as usize);
    }
    out
}

fn build(graph: &CodeGraph) -> Option<Built> {
    let mut files: Vec<(String, Value)> = Vec::new();
    let mut methods: HashMap<(String, i64), NodeId> = HashMap::new();
    let mut decl_nodes: HashMap<(String, i64), NodeId> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if p.get_string("language") != Some("ruby") {
            continue;
        }
        let path = p.get_string("path").unwrap_or("").to_owned();
        if node.node_type == NodeType::CodeFile {
            if let Some(model) = p.get_string("rb_model").and_then(|m| serde_json::from_str(m).ok()) {
                files.push((path.clone(), model));
            }
        }
        if let Some(i) = p.get_int("rb_method") {
            methods.insert((path.clone(), i), id);
        }
        if let Some(i) = p.get_int("rb_decl") {
            decl_nodes.insert((path.clone(), i), id);
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if files.is_empty() {
        return None;
    }
    callers.sort();
    files.sort_by(|a, b| a.0.cmp(&b.0));

    // fully qualified names of the declarations: compact paths nested in another
    // declaration resolve their first segment lexically (two passes)
    let mut fqns: HashMap<String, Vec<Option<String>>> = HashMap::new();
    let naive = |decls: &[Value], names: &[Option<String>], i: usize| -> Option<String> {
        let d = &decls[i];
        let path = d["path"].as_str().unwrap_or("");
        match d["outer"].as_u64() {
            _ if path.starts_with("::") => Some(path.trim_start_matches("::").to_owned()),
            Some(o) => names[o as usize].as_ref().map(|n| join(n, path)),
            None => Some(path.to_owned()),
        }
    };
    let mut known: HashSet<String> = HashSet::new();
    for (path, model) in &files {
        let decls = model["decls"].as_array().cloned().unwrap_or_default();
        let mut names: Vec<Option<String>> = Vec::new();
        for i in 0..decls.len() {
            let n = naive(&decls, &names, i);
            names.push(n);
        }
        for (i, n) in names.iter().enumerate() {
            if let Some(n) = n {
                if !decls[i]["path"].as_str().unwrap_or("").contains("::") || decls[i]["outer"].is_null() {
                    known.insert(n.clone());
                }
            }
        }
        fqns.insert(path.clone(), names);
    }
    for (path, model) in &files {
        let decls = model["decls"].as_array().cloned().unwrap_or_default();
        let mut names: Vec<Option<String>> = Vec::new();
        for (i, d) in decls.iter().enumerate() {
            let text = d["path"].as_str().unwrap_or("");
            let resolved = match d["outer"].as_u64() {
                Some(o) if text.contains("::") && !text.starts_with("::") => {
                    // first segment along the outer chain, then the top level
                    let (first, rest) = text.split_once("::").unwrap();
                    let mut chain = Vec::new();
                    let mut cur = Some(o as usize);
                    while let Some(c) = cur {
                        if let Some(n) = &names[c] {
                            chain.push(n.clone());
                        }
                        cur = decls[c]["outer"].as_u64().map(|x| x as usize);
                    }
                    chain.iter().map(|s| join(s, first)).find(|c| known.contains(c)).or_else(|| known.contains(first).then(|| first.to_owned())).map(|b| join(&b, rest))
                }
                _ => naive(&decls, &names, i),
            };
            names.push(resolved);
        }
        fqns.insert(path.clone(), names);
    }

    let chain_of = |path: &str, decls: &[Value], start: Option<usize>| chain_of(&fqns, path, decls, start);

    let mut index = Index {
        modules: HashMap::new(),
        constants: HashMap::new(),
        ancestors: Default::default(),
        children: HashMap::new(),
        mixed: HashSet::new(),
    };
    for (path, model) in &files {
        let decls = model["decls"].as_array().cloned().unwrap_or_default();
        for (i, d) in decls.iter().enumerate() {
            let Some(fqn) = fqns[path][i].clone() else { continue };
            let body_chain = chain_of(path, &decls, Some(i));
            let outer_chain = chain_of(path, &decls, d["outer"].as_u64().map(|x| x as usize));
            let m = index.modules.entry(fqn).or_default();
            let kind = d["kind"].as_str().unwrap_or("module").to_owned();
            if !m.kind.is_empty() && m.kind != kind {
                m.dynamic_any = true; // declared both as class and module: not provable
            }
            m.kind = kind;
            m.decls += 1;
            if let Some(s) = d["superclass"].as_str() {
                m.superclass.push((s.to_owned(), outer_chain.clone()));
            }
            for t in d["includes"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                m.includes.push((t.to_owned(), body_chain.clone()));
            }
            for t in d["extends"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                m.extends.push((t.to_owned(), body_chain.clone()));
            }
            m.prepends += d["prepends"].as_u64().unwrap_or(0) as usize;
            m.extend_self |= d["extend_self"].as_bool().unwrap_or(false);
            m.dynamic.extend(d["dynamic"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)));
            m.dynamic_any |= d["dynamic_any"].as_bool().unwrap_or(false);
            m.method_missing |= d["method_missing"].as_bool().unwrap_or(false);
            m.singleton_prepend |= d["singleton_prepend"].as_bool().unwrap_or(false);
            m.conditional |= d["conditional"].as_bool().unwrap_or(false);
        }
        for (i, f) in model["methods"].as_array().into_iter().flatten().enumerate() {
            let Some(decl) = f["decl"].as_u64().map(|d| d as usize) else { continue };
            let Some(fqn) = fqns[path][decl].clone() else { continue };
            let Some(id) = methods.get(&(path.clone(), i as i64)).copied() else { continue };
            let name = f["name"].as_str().unwrap_or("").to_owned();
            let conditional = f["conditional"].as_bool().unwrap_or(false);
            let m = index.modules.entry(fqn).or_default();
            if f["singleton"].as_bool().unwrap_or(false) {
                m.singleton.entry(name).or_default().push((id, conditional));
            } else {
                if f["module_function"].as_bool().unwrap_or(false) {
                    m.singleton.entry(name.clone()).or_default().push((id, conditional));
                }
                m.instance.entry(name).or_default().push((id, conditional));
            }
        }
        // module_function :a — the singleton copy of an instance method of that module
        for (i, d) in decls.iter().enumerate() {
            let Some(fqn) = fqns[path][i].clone() else { continue };
            for n in d["module_function_names"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                let m = index.modules.get_mut(&fqn).unwrap();
                let copies = m.instance.get(n).cloned().unwrap_or_default();
                if copies.is_empty() {
                    m.dynamic.insert(n.to_owned());
                }
                m.singleton.entry(n.to_owned()).or_default().extend(copies);
            }
        }
        for c in model["constants"].as_array().into_iter().flatten() {
            let scope = c["decl"].as_u64().map(|d| d as usize);
            let base = match scope {
                Some(d) => match &fqns[path][d] {
                    Some(n) => n.clone(),
                    None => continue,
                },
                None => String::new(),
            };
            let fqn = join(&base, c["name"].as_str().unwrap_or(""));
            index.constants.entry(fqn).or_default().push(Alias {
                target: c["alias"].as_str().map(str::to_owned),
                chain: chain_of(path, &decls, scope),
                conditional: c["conditional"].as_bool().unwrap_or(false),
            });
        }
    }

    // mixins applied to a module from outside its body (any file), the constant resolved
    // from the call's lexical scope: what they may override is not provable
    let mut applied: Vec<(String, String, Vec<String>)> = Vec::new();
    for (path, model) in &files {
        let decls = model["decls"].as_array().cloned().unwrap_or_default();
        for x in model["mixins"].as_array().into_iter().flatten() {
            let chain = chain_of(path, &decls, x["decl"].as_u64().map(|d| d as usize));
            if let Ok(target) = index.constant(x["target"].as_str().unwrap_or(""), &chain, 0) {
                let names = x["names"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_owned)).collect();
                applied.push((target, x["kind"].as_str().unwrap_or("").to_owned(), names));
            }
        }
    }
    let mut outside: HashMap<String, Applied> = HashMap::new();
    for (target, kind, names) in applied {
        let Some(m) = index.modules.get_mut(&target) else { continue };
        let o = outside.entry(target).or_default();
        let any = names.iter().any(|n| n == "*");
        match kind.as_str() {
            "prepend" => {
                m.prepends += 1;
                o.any = true;
            }
            "singleton" => {
                m.singleton_prepend = true;
                o.singleton = true;
            }
            // the names a block of `C.class_eval` defines; `*`: they are not written
            "eval" => {
                m.dynamic_any |= any;
                o.any |= any;
                m.dynamic.extend(names.iter().cloned());
                o.names.extend(names);
            }
            "eval_singleton" => {
                m.singleton_prepend |= any;
                o.singleton |= any;
                m.dynamic_singleton.extend(names.iter().cloned());
                o.singleton_names.extend(names);
            }
            "extend" => {
                m.dynamic_any = true;
                o.singleton = true;
            }
            _ => {
                m.dynamic_any = true;
                o.includes = true;
            }
        }
    }

    // the proven superclass and included modules of every module, reversed
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for (fqn, m) in &index.modules {
        let mut parents: Vec<String> = Vec::new();
        if m.kind == "class" {
            if let Ok(Some(parent)) = index.superclass(m) {
                parents.push(parent);
            }
        }
        for (text, chain) in &m.includes {
            if let Ok(target) = index.constant(text, chain, 0) {
                parents.push(target);
            }
        }
        for parent in parents {
            children.entry(parent).or_default().push(fqn.clone());
        }
    }
    index.children = children;

    // the modules mixed in other than by the `include M` of a class/module body
    let mut mixed: HashSet<String> = HashSet::new();
    // a method that mixes in one of its parameters mixes in the constants passed to it (matched by name: it only
    // blocks resolution)
    let mixing: HashSet<&str> = files.iter().flat_map(|(_, m)| m["mixing_methods"].as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
    for (path, model) in &files {
        let decls = model["decls"].as_array().cloned().unwrap_or_default();
        let passed = model["const_args"].as_array().into_iter().flatten().filter(|x| x["method"].as_str().is_some_and(|m| mixing.contains(m)));
        for x in model["dynamic_mixins"].as_array().into_iter().flatten().chain(passed) {
            let chain = chain_of(path, &decls, x["decl"].as_u64().map(|d| d as usize));
            if let Ok(target) = index.constant(x["target"].as_str().unwrap_or(""), &chain, 0) {
                mixed.insert(target);
            }
        }
    }
    index.mixed = mixed;
    Some(Built { files, methods, decl_nodes, callers, fqns, index, applied: outside })
}

pub fn resolve(graph: &mut CodeGraph) {
    let Some(Built { files, methods: _, decl_nodes, callers, fqns, index, .. }) = build(graph) else { return };
    let chain_of = |path: &str, decls: &[Value], start: Option<usize>| chain_of(&fqns, path, decls, start);

    // Extends/Implements edges for proven superclasses and included modules
    let mut decl_edges: Vec<(NodeId, NodeId, EdgeType)> = Vec::new();
    let first_decl: HashMap<String, NodeId> = {
        let mut out = HashMap::new();
        for (path, model) in &files {
            for i in 0..model["decls"].as_array().map(Vec::len).unwrap_or(0) {
                if let (Some(fqn), Some(id)) = (&fqns[path][i], decl_nodes.get(&(path.clone(), i as i64))) {
                    out.entry(fqn.clone()).or_insert(*id);
                }
            }
        }
        out
    };
    for (path, model) in &files {
        let decls = model["decls"].as_array().cloned().unwrap_or_default();
        for (i, d) in decls.iter().enumerate() {
            let Some(&from) = decl_nodes.get(&(path.clone(), i as i64)) else { continue };
            if let Some(s) = d["superclass"].as_str().filter(|s| *s != "?") {
                if let Ok(target) = index.constant(s, &chain_of(path, &decls, d["outer"].as_u64().map(|x| x as usize)), 0) {
                    if let Some(&to) = first_decl.get(&target) {
                        decl_edges.push((from, to, EdgeType::Extends));
                    }
                }
            }
            for t in d["includes"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                if let Ok(target) = index.constant(t, &chain_of(path, &decls, Some(i)), 0) {
                    if let Some(&to) = first_decl.get(&target) {
                        decl_edges.push((from, to, EdgeType::Implements));
                    }
                }
            }
        }
    }
    for (from, to, kind) in decl_edges {
        let _ = graph.add_edge(from, to, kind, PropertyMap::new());
    }

    let decls_of: HashMap<String, Vec<Value>> = files.iter().map(|(p, m)| (p.clone(), m["decls"].as_array().cloned().unwrap_or_default())).collect();
    let models: HashMap<&String, &Value> = files.iter().map(|(p, m)| (p, m)).collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let Some(decls) = decls_of.get(&path) else { continue };
        // a `module_function` method also runs with `self` the module
        let module_function = node.properties.get_int("rb_method").and_then(|i| models.get(&path)?["methods"].get(i as usize).cloned()).is_some_and(|f| {
            f["module_function"].as_bool().unwrap_or(false)
                || f["decl"].as_u64().and_then(|d| decls.get(d as usize)).is_some_and(|d| {
                    d["module_function_names"].as_array().into_iter().flatten().any(|n| n.as_str() == f["name"].as_str())
                })
        });
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("ruby_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let chain = chain_of(&path, decls, site["nesting"].as_u64().map(|x| x as usize));
            let (callee, resolver) = match resolve_site(&index, &site, &chain, module_function) {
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
                .with("call_site_kind", "call")
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                .with("rb_receiver", site["receiver"].as_str().unwrap_or("").to_owned())
                .with("rb_context", site["context"].as_str().unwrap_or("").to_owned())
                .with("rb_vcall", site["vcall"].as_bool().unwrap_or(false));
            if let Some(c) = site["constant"].as_str() {
                props = props.with("call_site_qualifier", c.to_owned());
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

fn resolve_site(index: &Index, site: &Value, chain: &[String], module_function: bool) -> Res<(NodeId, &'static str)> {
    let name = site["rawCallee"].as_str().unwrap_or("");
    let context = site["context"].as_str().unwrap_or("");
    let in_block = site["inBlock"].as_bool().unwrap_or(false);
    // `super` is decided by the common type flow
    if name == "super" {
        return Err("dynamic_dispatch");
    }
    // a receiverless (or `self.`) call in an instance method of a class/module of the repository
    if matches!(site["receiver"].as_str(), Some("none" | "self")) && context == "instance" && !in_block {
        let inner = chain.first().ok_or("dynamic_dispatch")?;
        if !index.modules.contains_key(inner) {
            return Err("external");
        }
        // self in a module's instance method is any includer: provable only when every
        // includer of the repository reaches the same method and the module is never mixed in dynamically
        if index.modules[inner].kind != "class" {
            return index.module_self(inner, name, module_function).map(|id| (id, "ruby_module_self_v1"));
        }
        return index.self_instance(inner, name).map(|id| (id, "ruby_self_instance_v1"));
    }
    let module = match site["receiver"].as_str().unwrap_or("") {
        "const" => index.constant(site["constant"].as_str().unwrap_or(""), chain, 0)?,
        "none" | "self" if !in_block && (context == "module_singleton" || (context == "top" && !chain.is_empty())) => {
            // self is the module (its singleton methods) or the class/module whose body runs
            let inner = chain.first().ok_or("dynamic_dispatch")?.clone();
            if context == "module_singleton" && index.modules.get(&inner).is_some_and(|m| m.kind != "module") {
                return Err("dynamic_dispatch");
            }
            inner
        }
        _ => return Err("dynamic_dispatch"),
    };
    if !index.modules.contains_key(&module) {
        return Err("external");
    }
    if name == "new" && index.modules[&module].kind == "class" {
        return match index.singleton(&module, "new", 0) {
            Ok(id) => Ok((id, "ruby_singleton_v1")),
            Err("external") => index.instance(&module, "initialize", 0).map(|id| (id, "ruby_initialize_v1")),
            Err(e) => Err(e),
        };
    }
    index.singleton(&module, name, 0).map(|id| (id, "ruby_singleton_v1"))
}

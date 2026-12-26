// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Groovy call
//! resolution where the static semantics proves the target. Type names resolve to
//! repository classes through enclosing/nested classes, the file, explicit imports and
//! the package (star and default imports prove nothing). An implicit or `this` call
//! resolves to the unique method of that name with a compatible arity in the class
//! hierarchy, only when the whole superclass chain is in the repository; `super`, static
//! `X.m()` and constructors likewise. Everything else stays unresolved with its reason.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
struct Meth {
    node: NodeId,
    name: String,
    params: i64,
    min: i64,
    varargs: bool,
    is_static: bool,
    types: Vec<String>,
    /// the written result type
    result: String,
}

/// A class is identified by its file and qualified name: scripts and default-package
/// classes of different files share qualified names (`build`, `GreetingService`).
type Key = (String, String);

struct Class {
    node: NodeId,
    kind: String,
    file: String,
    simple: String,
    outer: Option<Key>,
    extends: Vec<String>,
    implements: Vec<String>,
    methods: Vec<Meth>,
    /// the written types of the fields
    fields: HashMap<String, String>,
}

struct FileInfo {
    package: String,
    imports: Vec<Value>,
}

enum Type {
    Repo(Key),
    External,
    Unknown,
}

struct Tables {
    classes: HashMap<Key, Class>,
    by_qualified: HashMap<String, Vec<Key>>,
    files: HashMap<String, FileInfo>,
    by_package: HashMap<(String, String), Vec<Key>>,
    nested: HashMap<Key, Vec<Key>>,
    /// method -> the classes (simple name) whose metaclass gets it, or the path of a file that changes the
    /// metaclass of a value: any object of that file may be the one; `*` for any method
    metaclass: HashMap<String, HashSet<String>>,
    /// The file of the call being resolved
    file: RefCell<String>,
}

/// `args` of a method named as a value: whatever it takes.
const NAMED: i64 = -2;

fn compatible(m: &Meth, args: i64) -> bool {
    args == NAMED || (m.min <= args && args <= m.params) || (m.varargs && args >= m.params - 1)
}

fn strings(v: Option<&str>) -> Vec<String> {
    v.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
}

impl Tables {
    fn unique(keys: Option<&Vec<Key>>) -> Type {
        match keys.map(Vec::as_slice) {
            Some([k]) => Type::Repo(k.clone()),
            Some([_, _, ..]) => Type::Unknown,
            _ => Type::External,
        }
    }

    /// The type named `name` as seen from class `from`.
    fn resolve_type(&self, from: &Key, name: &str) -> Type {
        let name = name.split('<').next().unwrap_or(name).trim_end_matches("[]");
        let Some(origin) = self.classes.get(from) else { return Type::Unknown };
        let file = origin.file.clone();
        if name.contains('.') {
            if let Type::Repo(k) = Self::unique(self.by_qualified.get(name)) {
                return Type::Repo(k);
            }
            // `Outer.Inner`: the first segment resolves, the rest are nested classes.
            let mut parts = name.split('.');
            let head = parts.next().unwrap_or("");
            if let Type::Repo(k) = self.resolve_type(from, head) {
                let mut q = k.1.clone();
                for p in parts {
                    q = format!("{q}${p}");
                }
                let nested = (k.0.clone(), q);
                return if self.classes.contains_key(&nested) { Type::Repo(nested) } else { Type::Unknown };
            }
            // a fully qualified nested name `a.b.Outer.Inner`
            let matches: Vec<Key> = self.classes.keys().filter(|(_, q)| q.replace('$', ".") == name).cloned().collect();
            return match matches.as_slice() {
                [k] => Type::Repo(k.clone()),
                _ => Type::Unknown,
            };
        }
        // Enclosing classes and their nested classes.
        let mut scope = Some(from.clone());
        while let Some(s) = scope {
            if self.classes.get(&s).is_some_and(|c| c.simple == name) {
                return Type::Repo(s);
            }
            for n in self.nested.get(&s).into_iter().flatten() {
                if self.classes.get(n).is_some_and(|c| c.simple == name) {
                    return Type::Repo(n.clone());
                }
            }
            scope = self.classes.get(&s).and_then(|c| c.outer.clone());
        }
        // Top-level classes of the same file.
        for (k, c) in &self.classes {
            if c.file == file && c.outer.is_none() && c.simple == name {
                return Type::Repo(k.clone());
            }
        }
        let info = self.files.get(&file);
        // Explicit (non-star, non-static) imports, aliases included.
        for i in info.map(|f| f.imports.as_slice()).unwrap_or(&[]) {
            if i["star"].as_bool() == Some(true) || i["static"].as_bool() == Some(true) {
                continue;
            }
            let path = i["path"].as_str().unwrap_or("");
            let last = path.rsplit('.').next().unwrap_or(path);
            let visible = i["alias"].as_str().unwrap_or(last);
            if visible == name {
                return Self::unique(self.by_qualified.get(path));
            }
        }
        // Same package.
        let package = info.map(|f| f.package.clone()).unwrap_or_default();
        match self.by_package.get(&(package, name.to_string())).map(Vec::as_slice) {
            Some([k]) => return Type::Repo(k.clone()),
            Some(_) => return Type::Unknown,
            None => {}
        }
        // `import a.b.*`, before the default imports; the packages are searched in the order written,
        // and one outside the repository may have the name
        for i in info.map(|f| f.imports.as_slice()).unwrap_or(&[]) {
            if i["star"].as_bool() != Some(true) || i["static"].as_bool() == Some(true) {
                continue;
            }
            let package = i["path"].as_str().unwrap_or("").to_owned();
            match self.by_package.get(&(package.clone(), name.to_string())).map(Vec::as_slice) {
                Some([k]) => return Type::Repo(k.clone()),
                Some(_) => return Type::Unknown,
                None if self.files.values().any(|f| f.package == package) => {}
                None => return Type::Unknown,
            }
        }
        Type::Unknown
    }

    /// a type written in a class, as a value of it: a class of the repository, or a collection of the
    /// library with its type arguments.
    fn written(&self, from: &Key, written: &str) -> Option<Val> {
        let head = written.split('<').next().unwrap_or(written);
        let library = LISTS.contains(&head) || MAPS.contains(&head) || head == "Map.Entry";
        match self.resolve_type(from, written) {
            _ if written.ends_with("[]") => Some(Val::Library(from.clone(), written.to_owned())),
            Type::Repo(k) => Some(Val::Class(k, false)),
            _ if library => {
                let imported = self.files.get(&from.0).into_iter().flat_map(|f| &f.imports)
                    .filter(|i| i["star"].as_bool() != Some(true) && i["static"].as_bool() != Some(true))
                    .filter_map(|i| i["path"].as_str()).any(|p| p.rsplit('.').next() == Some(head) && !p.starts_with("java.util."));
                (!imported).then(|| Val::Library(from.clone(), written.to_owned()))
            }
            _ => None,
        }
    }

    /// The type arguments of a library value (an array has one).
    fn arguments(written: &str) -> Vec<String> {
        if let Some(element) = written.strip_suffix("[]") {
            return vec![element.to_owned()];
        }
        let Some(inner) = written.split_once('<').and_then(|(_, r)| r.strip_suffix('>')) else { return Vec::new() };
        let mut out = vec![String::new()];
        let mut depth = 0;
        for c in inner.chars() {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(String::new());
                    continue;
                }
                _ => {}
            }
            out.last_mut().unwrap().push(c);
        }
        out
    }

    /// A parameter of the closure given to a method of a library collection; the outer `None`: the method is not one that
    /// gives its elements to the closure.
    fn item(&self, from: &Key, written: &str, method: &str, index: usize, count: usize) -> Option<Option<Val>> {
        if !ITEM_METHODS.contains(&method) {
            return None;
        }
        let args = Self::arguments(written);
        let head = written.split('<').next().unwrap_or(written);
        let of = |i: usize| args.get(i).and_then(|a| self.written(from, a));
        let both = matches!(method, "sort" | "toSorted" | "max" | "min" | "unique" | "toUnique") && count == 2;
        Some(match (MAPS.contains(&head), index) {
            (true, _) if both => (args.len() == 2).then(|| Val::Library(from.clone(), format!("Map.Entry<{},{}>", args[0], args[1]))),
            (true, 0) if count == 1 => (args.len() == 2).then(|| Val::Library(from.clone(), format!("Map.Entry<{},{}>", args[0], args[1]))),
            (true, i) if count == 2 => of(i),
            (false, 0) => of(0),
            (false, 1) if both => of(0),
            _ => None,
        })
    }

    /// The value a method, property or index of a library collection gives.
    fn library_step(&self, from: &Key, written: &str, name: &str) -> Option<Val> {
        let args = Self::arguments(written);
        let head = written.split('<').next().unwrap_or(written);
        let position = match (head, name) {
            ("Map.Entry", "key" | "getKey") => 0,
            ("Map.Entry", "value" | "getValue") => 1,
            _ if MAPS.contains(&head) => match name {
                "[]" | "get" | "getOrDefault" | "remove" | "put" => 1,
                "findAll" | "sort" | "each" => return Some(Val::Library(from.clone(), written.to_owned())),
                "values" => return args.get(1).map(|v| Val::Library(from.clone(), format!("Collection<{v}>"))),
                "keySet" => return args.first().map(|k| Val::Library(from.clone(), format!("Set<{k}>"))),
                "entrySet" => return Some(Val::Library(from.clone(), format!("Set<Map.Entry<{},{}>>", args.first()?, args.get(1)?))),
                _ => return None,
            },
            (_, "[]" | "get" | "getAt" | "first" | "last" | "head" | "find" | "max" | "min" | "next" | "poll" | "peek" | "pop") => 0,
            (_, "each" | "eachWithIndex" | "findAll" | "sort" | "toSorted" | "reverse" | "unique" | "toUnique" | "tail" | "init" | "take" | "drop" | "takeWhile" | "dropWhile" | "iterator" | "toList" | "asImmutable") => {
                return Some(Val::Library(from.clone(), format!("List<{}>", args.first()?)));
            }
            _ => return None,
        };
        args.get(position).and_then(|a| self.written(from, a))
    }

    /// The traits of a class in the order their methods are found: the last written first, each before those it extends.
    fn traits(&self, class: &Key, chain: &mut Vec<Key>) {
        let Some(info) = self.classes.get(class) else { return };
        let inherited = info.extends.iter().filter(|_| info.kind == "trait");
        for written in info.implements.iter().rev().chain(inherited) {
            if let Type::Repo(q) = self.resolve_type(class, written) {
                if self.classes.get(&q).is_some_and(|x| x.kind == "trait") && !chain.contains(&q) {
                    chain.push(q.clone());
                    self.traits(&q, chain);
                }
            }
        }
    }

    /// The superclass chain of `class` (itself first) if every link is in the repository,
    /// with the repository traits/interfaces it implements.
    fn hierarchy(&self, class: &Key) -> Option<Vec<Key>> {
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut current = Some(class.clone());
        while let Some(c) = current {
            if !seen.insert(c.clone()) {
                return None;
            }
            let info = self.classes.get(&c)?;
            chain.push(c.clone());
            self.traits(&c, &mut chain);
            current = match info.extends.first() {
                None => None, // java.lang.Object (or groovy.lang.Script for scripts)
                Some(s) if info.kind == "script" && s == "groovy.lang.Script" => None,
                Some(s) => match self.resolve_type(&c, s) {
                    Type::Repo(q) => Some(q),
                    _ => return None,
                },
            };
        }
        Some(chain)
    }

    /// the repository part of the hierarchy of a type: the class, its traits, its superclasses and
    /// its interfaces, up to the first superclass outside the repository.
    fn known_hierarchy(&self, class: &Key) -> Vec<Key> {
        let mut chain = Vec::new();
        let mut queue = std::collections::VecDeque::from([class.clone()]);
        let mut interfaces = Vec::new();
        while let Some(c) = queue.pop_front().or_else(|| interfaces.pop()) {
            let Some(info) = self.classes.get(&c).filter(|_| !chain.contains(&c)) else { continue };
            chain.push(c.clone());
            for t in &info.implements {
                if let Type::Repo(q) = self.resolve_type(&c, t) {
                    if self.classes.get(&q).is_some_and(|x| x.kind == "trait") { queue.push_front(q) } else { interfaces.push(q) }
                }
            }
            if let Some(Type::Repo(q)) = info.extends.first().map(|s| self.resolve_type(&c, s)) {
                if info.kind == "trait" { queue.push_front(q) } else { queue.push_back(q) }
            }
        }
        chain
    }

    /// every closure around a site is given to a method of a library collection, which runs it with the
    /// `this` of the method around it.
    fn keeps_this(&self, owner: &Key, site: &Value) -> bool {
        site["closureDepth"].as_u64().unwrap_or(0) == 0
            || site["closures"].as_array().is_some_and(|all| all.iter().all(|c| {
                let Some((item, path)) = c.as_array().and_then(|c| c.split_last()) else { return false };
                match self.path_type(owner, path, false) {
                    Some(Val::Library(from, written)) => self.item(&from, &written, item[1].as_str().unwrap_or(""), 0, 1).is_some(),
                    _ => false,
                }
            }))
    }

    /// what a receiver path is: an instance of a class (or the class itself: `true`), or a library
    /// collection.
    fn path_type(&self, owner: &Key, path: &[Value], in_closure: bool) -> Option<Val> {
        let field = |class: &Key, name: &str| self.known_hierarchy(class).into_iter().find_map(|c| self.classes.get(&c)?.fields.get(name).map(|ty| (c.clone(), ty.clone())));
        let result = |class: &Key, name: &str, args: i64, statics: bool| -> Option<Val> {
            let chain = self.known_hierarchy(class);
            let id = self.method(&chain, name, args, statics, &Value::Null).ok()?;
            chain.iter().find_map(|c| self.classes.get(c)?.methods.iter().find(|m| m.node == id).map(|m| (c, m.result.as_str())))
                .and_then(|(c, ty)| self.written(c, ty))
        };
        let (base, steps) = path.split_first()?;
        let first = base[1].as_str().unwrap_or("");
        let mut skip = 0;
        let mut value = match base[0].as_str()? {
            "type" => self.written(owner, first)?,
            "either" => {
                let one = self.path_type(owner, base[1].as_array()?, in_closure)?;
                let other = self.path_type(owner, base[2].as_array()?, in_closure)?;
                if one != other {
                    return None;
                }
                one
            }
            // in a closure `this`, a field and a method may be the delegate's
            _ if in_closure && !first.starts_with(|c: char| c.is_uppercase()) => return None,
            "this" => Val::Class(owner.clone(), false),
            "own" => result(owner, first, base[2].as_i64()?, false)?,
            _ => match field(owner, first) {
                Some((declared, ty)) => self.written(&declared, &ty)?,
                None if first.starts_with(|c: char| c.is_uppercase()) => match self.resolve_type(owner, first) {
                    Type::Repo(k) => Val::Class(k, true),
                    _ => return None,
                },
                // `a.b.T`: a class by its full name
                None => {
                    let mut name = first.to_owned();
                    loop {
                        let step = steps.get(skip).filter(|s| s[0] == "field")?;
                        skip += 1;
                        name = format!("{name}.{}", step[1].as_str()?);
                        if step[1].as_str()?.starts_with(|c: char| c.is_uppercase()) {
                            let Type::Repo(k) = Self::unique(self.by_qualified.get(&name)) else { return None };
                            break Val::Class(k, true);
                        }
                    }
                }
            },
        };
        for step in &steps[skip..] {
            let kind = step[0].as_str()?;
            let name = step[1].as_str().unwrap_or("[]");
            value = match &value {
                Val::Library(from, written) if kind == "item" => self.item(from, written, name, step[2].as_u64()? as usize, step[3].as_u64()? as usize)??,
                Val::Library(from, written) => self.library_step(from, written, name)?,
                Val::Class(class, is_static) => match kind {
                    "call" => result(class, name, step[2].as_i64()?, *is_static)?,
                    "index" => result(class, "getAt", 1, false)?,
                    "item" => return None,
                    // a property is read through its getter when the class has one
                    _ => match field(class, name) {
                        Some((declared, ty)) => self.written(&declared, &ty)?,
                        None => {
                            let mut getter = name.chars();
                            let getter = format!("get{}{}", getter.next()?.to_uppercase(), getter.as_str());
                            result(class, &getter, 0, *is_static)?
                        }
                    },
                },
            };
        }
        Some(value)
    }

    /// `import static a.T.m` and `import static a.T.*`: the class and method a bare name calls.
    fn static_import(&self, owner: &Key, name: &str, args: i64, types: &Value) -> Result<NodeId, &'static str> {
        let imports = || self.files.get(&owner.0).into_iter().flat_map(|f| &f.imports).filter(|i| i["static"].as_bool() == Some(true));
        let named = imports().find(|i| i["star"].as_bool() != Some(true) && i["alias"].as_str().or(i["member"].as_str()) == Some(name));
        let from = |i: &Value, member: &str| match Self::unique(self.by_qualified.get(i["path"].as_str().unwrap_or(""))) {
            Type::Repo(k) => self.method(&self.known_hierarchy(&k), member, args, true, types),
            _ => Err("external_class"),
        };
        if let Some(i) = named {
            return from(i, i["member"].as_str().unwrap_or(name));
        }
        for i in imports().filter(|i| i["star"].as_bool() == Some(true)) {
            match from(i, name) {
                Err("not_found") => {}
                found => return found,
            }
        }
        Err("not_found")
    }

    /// Groovy chooses the overload by the runtime types of the arguments: the one whose parameters
    /// are exactly those types, when every argument is a literal or a construction.
    fn exact<'m>(&self, from: &Key, candidates: &[&'m Meth], types: &Value) -> Option<&'m Meth> {
        let types = types.as_array()?;
        let mut fits = candidates.iter().filter(|m| m.types.len() == types.len() && m.types.iter().zip(types).all(|(p, a)| match a.as_str() {
            Some("int") => matches!(p.as_str(), "int" | "Integer"),
            Some("boolean") => matches!(p.as_str(), "boolean" | "Boolean"),
            Some(t) => p == t || *p == format!("java.lang.{t}"),
            None => match (a["new"].as_str().map(|t| self.resolve_type(from, t)), self.classes.values().flat_map(|c| &c.methods).find(|x| x.node == m.node)) {
                (Some(Type::Repo(k)), Some(_)) => {
                    let declaring = self.classes.iter().find(|(_, c)| c.methods.iter().any(|x| x.node == m.node)).map(|(k, _)| k.clone());
                    declaring.is_some_and(|d| matches!(self.resolve_type(&d, p), Type::Repo(q) if q == k))
                }
                _ => false,
            },
        }));
        fits.next().filter(|_| fits.next().is_none()).copied()
    }

    fn method(&self, chain: &[Key], name: &str, args: i64, statics: bool, types: &Value) -> Result<NodeId, &'static str> {
        let given = |method: &str| self.metaclass.get(method).is_some_and(|classes| classes.contains(self.file.borrow().as_str()) || chain.iter().filter_map(|c| self.classes.get(c)).any(|c| classes.contains(&c.simple)));
        if given(name) || given("*") {
            return Err("metaclass");
        }
        // A signature already declared by a more derived class overrides the inherited one.
        let mut seen: HashSet<&[String]> = HashSet::new();
        let mut candidates: Vec<&Meth> = Vec::new();
        for m in chain.iter().filter_map(|c| self.classes.get(c)).flat_map(|c| c.methods.iter()) {
            if m.name != name || !seen.insert(m.types.as_slice()) {
                continue;
            }
            if (!statics || m.is_static) && compatible(m, args) {
                candidates.push(m);
            }
        }
        match candidates.as_slice() {
            [m] => Ok(m.node),
            [] => Err("not_found"),
            _ => chain.first().and_then(|c| self.exact(c, &candidates, types)).map(|m| m.node).ok_or("ambiguous"),
        }
    }
}

/// a value of a receiver path.
#[derive(Clone, PartialEq)]
enum Val {
    Class(Key, bool),
    /// a collection of the library: the class it is written in, and the type as written
    Library(Key, String),
}

const LISTS: &[&str] = &["List", "ArrayList", "LinkedList", "Collection", "Iterable", "Iterator", "Set", "HashSet", "LinkedHashSet", "TreeSet", "SortedSet", "Queue", "Deque", "ArrayDeque"];
const MAPS: &[&str] = &["Map", "HashMap", "LinkedHashMap", "TreeMap", "SortedMap", "ConcurrentHashMap"];
/// The methods of the collections that give their elements to a closure and run it at once, with its own delegate.
const ITEM_METHODS: &[&str] = &["for", "each", "eachWithIndex", "reverseEach", "collect", "collectMany", "collectEntries", "find", "findAll", "findIndexOf", "findResult", "findResults", "any", "every", "sum", "max", "min",
    "sort", "toSorted", "unique", "toUnique", "groupBy", "countBy", "count", "split", "takeWhile", "dropWhile", "removeAll", "retainAll", "removeIf", "forEach"];

/// marker of the edges of the operators, written again on every pass.
const OPERATOR_RESOLVER: &str = "groovy_operator_v1";

/// `a + b` and `a[i]` on a value whose class defines `plus` or `getAt`. No site stays open for the
/// others: nearly all of them are operators of the library.
fn operators(graph: &mut CodeGraph, t: &Tables) {
    let stale: Vec<_> = graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(OPERATOR_RESOLVER)).map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let users: Vec<(NodeId, String, String)> = graph.iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("groovy"))
        .filter_map(|(id, n)| Some((id, n.properties.get_string("path")?.to_owned(), n.properties.get_string("groovy_operators")?.to_owned())))
        .collect();
    for (caller, file, raw) in users {
        for site in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
            let owner: Key = (file.clone(), site["owner"].as_str().unwrap_or("").to_owned());
            let name = site["callee"].as_str().unwrap_or("");
            t.file.replace(file.clone());
            let Some(Val::Class(class, false)) = site["path"].as_array().and_then(|p| t.path_type(&owner, p, false)) else { continue };
            let Ok(target) = t.method(&t.known_hierarchy(&class), name, 1, false, &Value::Null) else { continue };
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", OPERATOR_RESOLVER)
                .with("resolved_by", OPERATOR_RESOLVER)
                .with("is_direct", "true")
                .with("call_site_kind", "operator")
                .with("call_site_callee", name.to_owned())
                .with("call_site_id", format!("{file}:{}:{}:operator", site["line"], site["startByte"]));
            for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte")] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
        }
    }
}

/// marker of the inheritance edges this pass owns.
const INHERIT_RESOLVER: &str = "groovy_inherit_v1";

/// an Extends edge for every `extends` clause and an Implements edge for every
/// `implements` clause whose type `resolve_type` proves to be a unique repository class, synchronised with the
/// current declarations on every pass (stale edges removed, missing ones added).
fn inherit(graph: &mut CodeGraph, t: &Tables) {
    let mut desired: HashSet<(NodeId, NodeId, EdgeType)> = HashSet::new();
    for (key, class) in &t.classes {
        let clauses = class.extends.iter().map(|s| (s, EdgeType::Extends)).chain(class.implements.iter().map(|s| (s, EdgeType::Implements)));
        for (name, clause) in clauses {
            let Type::Repo(target) = t.resolve_type(key, name) else { continue };
            if target == *key {
                continue;
            }
            let target_kind = t.classes[&target].kind.as_str();
            // The model keeps an interface's `extends` with `implements` and the type of an anonymous class
            // (`new X() {…}`) with `extends`: the edge follows the kinds of both ends.
            let edge = match class.kind.as_str() {
                "interface" | "annotation" => EdgeType::Extends,
                "trait" => clause,
                _ if matches!(target_kind, "interface" | "trait" | "annotation") => EdgeType::Implements,
                _ => EdgeType::Extends,
            };
            desired.insert((class.node, t.classes[&target].node, edge));
        }
    }
    let mut stale = Vec::new();
    for (edge_id, edge) in graph.iter_edges() {
        if matches!(edge.edge_type, EdgeType::Extends | EdgeType::Implements)
            && edge.properties.get_string("resolver") == Some(INHERIT_RESOLVER)
            && !desired.remove(&(edge.source_id, edge.target_id, edge.edge_type))
        {
            stale.push(edge_id);
        }
    }
    for edge_id in stale {
        let _ = graph.delete_edge(edge_id);
    }
    let mut missing: Vec<_> = desired.into_iter().collect();
    missing.sort_by_key(|(s, t, e)| (*s, *t, *e == EdgeType::Implements));
    for (source, target, edge) in missing {
        let props = PropertyMap::new().with("resolver", INHERIT_RESOLVER).with("resolved_by", INHERIT_RESOLVER);
        let _ = graph.add_edge(source, target, edge, props);
    }
}

/// Groovy: every annotation use
/// (`annotation_uses` of a class or method) is resolved as a type from its class (enclosing classes, the file, explicit
/// imports, the package): a repository type gives `References` owner → it (`groovy_annotation_v1`).
fn annotations(graph: &mut CodeGraph, t: &Tables, qualified_of: &HashMap<NodeId, Key>, parent: &HashMap<NodeId, NodeId>) {
    const RESOLVER: &str = "groovy_annotation_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let node_of: HashMap<&Key, NodeId> = qualified_of.iter().map(|(id, k)| (k, *id)).collect();
    let owners: Vec<(NodeId, Key, String)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("groovy"))
        .filter_map(|(id, n)| {
            let raw = n.properties.get_string("annotation_uses")?.to_owned();
            let key = qualified_of.get(&id).or_else(|| parent.get(&id).and_then(|c| qualified_of.get(c)))?.clone();
            Some((id, key, raw))
        })
        .collect();
    let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
    for (owner, key, raw) in owners {
        for u in serde_json::from_str::<Vec<serde_json::Value>>(&raw).unwrap_or_default() {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let text = text.trim().trim_start_matches('@');
            let name: String = text[..text.find('(').unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect();
            if name.is_empty() {
                continue;
            }
            let Type::Repo(target_key) = t.resolve_type(&key, &name) else { continue };
            let Some(&target) = node_of.get(&target_key) else { continue };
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

pub(super) fn resolve(graph: &mut CodeGraph) {
    let groovy = |n: &codegraph::Node| n.properties.get_string("language") == Some("groovy");
    if !graph.iter_nodes().any(|(_, n)| groovy(n) && n.node_type == NodeType::CodeFile) {
        return;
    }
    let mut t = Tables { classes: HashMap::new(), by_qualified: HashMap::new(), files: HashMap::new(), by_package: HashMap::new(), nested: HashMap::new(), metaclass: HashMap::new(), file: RefCell::default() };
    let mut parent: HashMap<NodeId, NodeId> = HashMap::new();
    for (_, e) in graph.iter_edges() {
        if e.edge_type == EdgeType::Contains {
            parent.insert(e.target_id, e.source_id);
        }
    }
    let mut qualified_of: HashMap<NodeId, Key> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        if !groovy(n) {
            continue;
        }
        let p = &n.properties;
        if n.node_type == NodeType::CodeFile {
            for (class, method) in p.get_string("groovy_metaclass").and_then(|s| serde_json::from_str::<Vec<(String, String)>>(s).ok()).unwrap_or_default() {
                let class = if class.is_empty() { p.get_string("path").unwrap_or("").to_owned() } else { class };
                t.metaclass.entry(method).or_default().insert(class);
            }
            t.files.insert(p.get_string("path").unwrap_or("").to_string(), FileInfo {
                package: p.get_string("groovy_package").unwrap_or("").to_string(),
                imports: p.get_string("groovy_imports").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default(),
            });
        } else if matches!(n.node_type, NodeType::Class | NodeType::Interface) && p.get_string("groovy_kind").is_some() {
            qualified_of.insert(id, (p.get_string("path").unwrap_or("").to_string(), p.get_string("qualified_name").unwrap_or("").to_string()));
        }
    }
    for (id, n) in graph.iter_nodes() {
        let Some(k) = qualified_of.get(&id) else { continue };
        let p = &n.properties;
        let outer = parent.get(&id).and_then(|o| qualified_of.get(o)).cloned();
        let file = p.get_string("path").unwrap_or("").to_string();
        let simple = p.get_string("name").unwrap_or("").to_string();
        if outer.is_none() {
            let package = t.files.get(&file).map(|f| f.package.clone()).unwrap_or_default();
            t.by_package.entry((package, simple.clone())).or_default().push(k.clone());
        } else if let Some(o) = &outer {
            t.nested.entry(o.clone()).or_default().push(k.clone());
        }
        t.by_qualified.entry(k.1.clone()).or_default().push(k.clone());
        t.classes.insert(k.clone(), Class {
            node: id,
            kind: p.get_string("groovy_kind").unwrap_or("").to_string(),
            file,
            simple,
            outer,
            extends: strings(p.get_string("groovy_extends")),
            implements: strings(p.get_string("groovy_implements")),
            methods: Vec::new(),
            fields: p.get_string("groovy_field_types").and_then(|s| serde_json::from_str::<Vec<(String, String)>>(s).ok()).unwrap_or_default().into_iter().collect(),
        });
    }
    let mut owner_of: HashMap<NodeId, Key> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        if n.node_type != NodeType::Function || !groovy(n) {
            continue;
        }
        let Some(q) = parent.get(&id).and_then(|c| qualified_of.get(c)).cloned() else { continue };
        owner_of.insert(id, q.clone());
        let p = &n.properties;
        if !matches!(p.get_string("groovy_kind"), Some("method" | "constructor")) {
            continue;
        }
        let m = Meth {
            node: id,
            name: p.get_string("groovy_method").unwrap_or("").to_string(),
            params: p.get_int("groovy_params").unwrap_or(0),
            min: p.get_int("groovy_min_params").unwrap_or(0),
            varargs: p.get_bool("groovy_varargs").unwrap_or(false),
            is_static: p.get_bool("is_static").unwrap_or(false),
            types: strings(p.get_string("groovy_param_types")),
            result: p.get_string("groovy_result").unwrap_or("").to_owned(),
        };
        if let Some(c) = t.classes.get_mut(&q) {
            c.methods.push(m);
        }
    }

    inherit(graph, &t);
    annotations(graph, &t, &qualified_of, &parent);
    operators(graph, &t);

    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| groovy(n) && n.properties.get_string("unresolved_call_sites").is_some())
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut remaining = Vec::new();
        let mut changed = false;
        let mut typed_target: Option<NodeId> = None;
        t.file.replace(node.properties.get_string("path").unwrap_or("").to_owned());
        for mut site in sites {
            // a receiver whose type the source writes
            let typed = matches!(site["reason"].as_str(), Some("receiver_variable" | "receiver_expression")).then(|| site["path"].as_array().cloned()).flatten();
            let owner: Key = (node.properties.get_string("path").unwrap_or("").to_string(), site["owner"].as_str().unwrap_or("").to_string());
            let keeps_this = t.keeps_this(&owner, &site);
            let own = site["reason"].as_str() == Some("closure_delegate") && keeps_this;
            if site["reason"].as_str() != Some("scope") && typed.is_none() && !own {
                remaining.push(site);
                continue;
            }
            let name = site["callee"].as_str().unwrap_or("").to_string();
            let args = site["args"].as_i64().unwrap_or(-1);
            let kind = site["kind"].as_str().unwrap_or("");
            let receiver = site["receiver"].as_str().unwrap_or("");
            let dynamic = |q: &Key| {
                t.hierarchy(q).map(|chain| {
                    chain.iter().filter_map(|c| t.classes.get(c)).flat_map(|c| c.methods.iter()).any(|m| m.name == "methodMissing" || m.name == "invokeMethod")
                })
            };
            if let Some(path) = &typed {
                let found = t.path_type(&owner, path, !keeps_this).and_then(|v| match v {
                    Val::Class(class, statics) => t.method(&t.known_hierarchy(&class), &name, args, statics, &site["argTypes"]).ok(),
                    Val::Library(..) => None,
                });
                if found.is_none() {
                    remaining.push(site);
                    continue;
                }
                typed_target = found;
            }
            let outcome: Result<(NodeId, &str), &str> = match (kind, receiver) {
                _ if typed_target.is_some() => Ok((typed_target.take().unwrap_or_default(), "groovy_typed_receiver_v1")),
                ("method" | "safe", "implicit" | "this") => {
                    // The class, then (for inner/anonymous classes) the enclosing classes.
                    let mut scope = Some(owner.clone());
                    let mut result = Err("not_found");
                    while let Some(c) = scope {
                        match t.hierarchy(&c) {
                            None => {
                                result = Err("external_supertype");
                                break;
                            }
                            Some(chain) => match t.method(&chain, &name, args, false, &site["argTypes"]) {
                                Ok(m) => {
                                    result = Ok((m, "groovy_class_scope_v1"));
                                    break;
                                }
                                Err(open @ ("ambiguous" | "metaclass")) => {
                                    result = Err(open);
                                    break;
                                }
                                Err(_) if dynamic(&c) == Some(true) => {
                                    result = Err("dynamic_dispatch");
                                    break;
                                }
                                Err(_) if receiver == "this" => break,
                                Err(_) => {}
                            },
                        }
                        scope = t.classes.get(&c).and_then(|x| x.outer.clone());
                    }
                    if result == Err("not_found") && receiver == "implicit" {
                        result = t.static_import(&owner, &name, args, &site["argTypes"]).map(|m| (m, "groovy_static_import_v1"));
                    }
                    result
                }
                ("method" | "safe", "super") => match t.classes.get(&owner).and_then(|c| c.extends.first().cloned()) {
                    None => Err("external_supertype"),
                    Some(s) => match t.resolve_type(&owner, &s) {
                        Type::Repo(q) => match t.hierarchy(&q) {
                            Some(chain) => t.method(&chain, &name, args, false, &site["argTypes"]).map(|m| (m, "groovy_class_scope_v1")),
                            None => Err("external_supertype"),
                        },
                        _ => Err("external_supertype"),
                    },
                },
                ("method" | "safe", r) if r.starts_with("var:") => match t.resolve_type(&owner, &r[4..]) {
                    Type::Repo(q) => match t.hierarchy(&q) {
                        Some(chain) => t.method(&chain, &name, args, true, &site["argTypes"]).map(|m| (m, "groovy_static_v1")),
                        None => Err("external_supertype"),
                    },
                    Type::External => Err("external_class"),
                    Type::Unknown => Err("unknown_type"),
                },
                ("ctor", _) => {
                    let anonymous = (owner.0.clone(), name.clone());
                    let target = if t.classes.contains_key(&anonymous) { Type::Repo(anonymous) } else { t.resolve_type(&owner, &name) };
                    match target {
                        Type::Repo(q) => {
                            let c = &t.classes[&q];
                            let ctors: Vec<&Meth> = c.methods.iter().filter(|m| m.name == "<init>").collect();
                            let fits: Vec<&&Meth> = ctors.iter().filter(|m| compatible(m, args)).collect();
                            match (ctors.is_empty(), fits.as_slice()) {
                                (true, _) if args == 0 || c.kind == "class" && name.contains('$') && name.rsplit('$').next().is_some_and(|x| x.chars().all(|d| d.is_ascii_digit())) => {
                                    Ok((c.node, "groovy_constructor_v1"))
                                }
                                (false, [m]) => Ok((m.node, "groovy_constructor_v1")),
                                (false, [_, _, ..]) => {
                                    let fits: Vec<&Meth> = fits.iter().map(|m| **m).collect();
                                    t.exact(&owner, &fits, &site["argTypes"]).map(|m| (m.node, "groovy_constructor_v1")).ok_or("ambiguous")
                                }
                                _ => Err("not_found"),
                            }
                        }
                        Type::External => Err("external_class"),
                        Type::Unknown => Err("unknown_type"),
                    }
                }
                ("this_ctor" | "super_ctor", _) => {
                    let class = if kind == "this_ctor" {
                        Some(owner.clone())
                    } else {
                        t.classes.get(&owner).and_then(|c| c.extends.first().cloned()).and_then(|s| match t.resolve_type(&owner, &s) {
                            Type::Repo(q) => Some(q),
                            _ => None,
                        })
                    };
                    match class.and_then(|q| t.classes.get(&q)) {
                        Some(c) => {
                            let ctors = c.methods.iter().filter(|m| m.name == "<init>").count();
                            let fits: Vec<&Meth> = c.methods.iter().filter(|m| m.name == "<init>" && compatible(m, args)).collect();
                            match fits.as_slice() {
                                // no declared constructor: the default one (the class)
                                [] if ctors == 0 && args == 0 => Ok((c.node, "groovy_constructor_v1")),
                                [m] => Ok((m.node, "groovy_constructor_v1")),
                                [] => Err("not_found"),
                                _ => Err("ambiguous"),
                            }
                        }
                        None => Err("external_supertype"),
                    }
                }
                _ => Err("receiver_expression"),
            };
            match outcome {
                Ok((callee, resolver)) => {
                    let mut props = PropertyMap::new()
                        .with("resolver_evidence_version", 1i64)
                        .with("resolution_status", "resolved_static")
                        .with("resolver", resolver)
                        .with("resolved_by", resolver)
                        .with("is_direct", "true")
                        .with("call_site_kind", kind.to_string())
                        .with("call_site_receiver", receiver.to_string())
                        .with("call_site_callee", name.clone())
                        .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
                    for (source, destination) in [("line", "call_site_line"), ("column", "call_site_column"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte"), ("args", "call_site_args")] {
                        if let Some(value) = site[source].as_i64() {
                            props = props.with(destination, value);
                        }
                    }
                    if site["enumConstant"].as_bool() == Some(true) {
                        props = props.with("call_site_enum_constant", true);
                    }
                    let _ = graph.add_edge(caller, callee, EdgeType::Calls, props);
                    changed = true;
                }
                Err(reason) => {
                    site["reason"] = Value::String(reason.to_string());
                    changed = true;
                    remaining.push(site);
                }
            }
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
        let props = node.properties.clone().with("unresolved_calls", names).with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
    let _ = owner_of;
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! one type-flow pass shared by every configured language, run after the language resolvers on the call
//! sites they left open. The receiver of a call is typed only from facts written in the source (`self`/`this`,
//! typed parameters and locals, constructions, declared return and field types, transparent wrappers); the method is
//! looked up on that type, then on its supertypes. A `Calls` edge is created only when the type and the method are
//! both unique; otherwise the site stays open and, when the type is proven, carries `flowType` for the ranking.
//! A per-language syntax table (tree-sitter node kinds and fields) is the only language-specific part.
use codegraph::{CodeGraph, EdgeType, Node as GraphNode, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::tree_sitter::{Language, Node, Parser, Tree};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[path = "type_flow_static.rs"]
mod statics;
/// Scala, Swift, Dart, PHP and Ruby
#[path = "type_flow_lang/mod.rs"]
mod lang;

// the syntax read, the facts of the graph, the evaluation of a receiver
#[path = "type_flow_syntax.rs"]
mod syntax;
#[path = "type_flow_facts.rs"]
mod facts;
#[path = "type_flow_eval.rs"]
mod eval;
use syntax::*;
// the rules of one language each
#[path = "type_flow_rust.rs"]
mod rust_rules;
#[path = "type_flow_cpp.rs"]
mod cpp_rules;
#[path = "type_flow_go.rs"]
mod go_rules;
#[path = "type_flow_rust_paths.rs"]
mod rust_paths_rules;
use rust_paths_rules::{mentions, replace_words};
use rust_rules::*;
use cpp_rules::*;
pub(crate) use cpp_rules::{cpp_select, foreign_member, CppName};

pub(crate) const RESOLVER: &str = "common_type_flow_v1";
const MAX_DEPTH: usize = 12;
const MAX_FILE_BYTES: u64 = crate::indexer::MAX_SOURCE_BYTES;
const CACHE_FILES: usize = 64;

/// The languages of one syntax table (C and C++ share the C++ table and grammar).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Family {
    Rust,
    Cpp,
    Java,
    CSharp,
    Kotlin,
    Go,
}

pub(crate) fn family(language: &str) -> Option<Family> {
    Some(match language {
        "rust" => Family::Rust,
        "cpp" | "c" => Family::Cpp,
        "java" => Family::Java,
        "csharp" => Family::CSharp,
        "kotlin" => Family::Kotlin,
        "go" => Family::Go,
        _ => return None,
    })
}

/// The languages whose calls `script_flow` decides from the scopes of the source.
fn is_script(language: &str) -> bool {
    matches!(language, "python" | "typescript" | "javascript" | "tsx" | "jsx")
}

/// C++ class nodes may carry no `language`: the file extension decides.
fn family_of_node(node: &GraphNode) -> Option<Family> {
    if let Some(f) = node.properties.get_string("language").and_then(family) {
        return Some(f);
    }
    let path = node.properties.get_string("path")?;
    let ext = path.rsplit('.').next()?;
    match ext {
        "h" | "hh" | "hpp" | "hxx" | "cc" | "cpp" | "cxx" | "c" | "c++" | "h++" | "tcc" | "tpp" | "txx" | "ipp" | "inl" | "ixx" | "cppm" => Some(Family::Cpp),
        // some parsers (Go structs) do not write `language` on every node; the types of Java, C#
        // and Kotlin are read by `statics`
        "go" => Some(Family::Go),
        "rs" => Some(Family::Rust),
        _ => None,
    }
}

fn grammar(f: Family) -> Language {
    match f {
        Family::Rust => codegraph_rust::tree_sitter_language(),
        Family::Cpp => codegraph_cpp::tree_sitter_language(),
        Family::Java => codegraph_java::tree_sitter_language(),
        Family::CSharp => codegraph_csharp::tree_sitter_language(),
        Family::Kotlin => codegraph_kotlin::tree_sitter_language(),
        Family::Go => codegraph_go::tree_sitter_language(),
    }
}

/// The per-language syntax table.
struct Syntax {
    /// Call node kinds.
    calls: &'static [&'static str],
    /// Named functions (the scope that ends the search for locals and provides the owner).
    functions: &'static [&'static str],
    /// Anonymous functions: their parameters shadow, their body still sees the outer locals.
    lambdas: &'static [&'static str],
    /// Class-like declarations, with the field holding their name.
    classes: &'static [&'static str],
    /// Constructs that bind names in a pattern (loops, arms, handlers): a name bound there is never typed.
    binders: &'static [(&'static str, &'static str)],
    /// A free call `f()` inside a method may call a member of the class.
    implicit_member: bool,
    /// Methods are overloaded by arity.
    overloads: bool,
    /// `T(…)` constructs `T`.
    call_constructs: bool,
    /// Names of constructor functions besides the class name.
    constructor_names: &'static [&'static str],
    /// Function-like macros whose first argument is the fixture the body is a method of (GoogleTest).
    fixture_macros: &'static [&'static str],
}

const RUST: Syntax = Syntax {
    calls: &["call_expression"],
    functions: &["function_item"],
    lambdas: &["closure_expression"],
    classes: &["struct_item", "enum_item", "union_item", "trait_item"],
    binders: &[("for_expression", "pattern"), ("match_arm", "pattern"), ("let_condition", "pattern")],
    implicit_member: false,
    overloads: false,
    call_constructs: false,
    constructor_names: &[],
    fixture_macros: &[],
};
const CPP: Syntax = Syntax {
    calls: &["call_expression", "new_expression"],
    functions: &["function_definition"],
    lambdas: &["lambda_expression"],
    classes: &["class_specifier", "struct_specifier", "union_specifier"],
    binders: &[("for_range_loop", "declarator"), ("catch_clause", "parameters")],
    implicit_member: true,
    overloads: true,
    call_constructs: true,
    constructor_names: &[],
    fixture_macros: &["TEST_F", "TEST_P", "TYPED_TEST", "TYPED_TEST_P"],
};
/// Java, C# and Kotlin have no table: `statics` reads their sources and decides their calls.
const NO_TABLE: Syntax = Syntax {
    calls: &[],
    functions: &[],
    lambdas: &[],
    classes: &[],
    binders: &[],
    implicit_member: false,
    overloads: false,
    call_constructs: false,
    constructor_names: &[],
    fixture_macros: &[],
};
const GO: Syntax = Syntax {
    calls: &["call_expression"],
    functions: &["function_declaration", "method_declaration"],
    lambdas: &["func_literal"],
    classes: &["type_spec"],
    binders: &[("range_clause", "left"), ("type_switch_statement", "alias")],
    implicit_member: false,
    overloads: false,
    call_constructs: false,
    constructor_names: &[],
    fixture_macros: &[],
};

fn syntax(f: Family) -> &'static Syntax {
    match f {
        Family::Rust => &RUST,
        Family::Cpp => &CPP,
        Family::Java | Family::CSharp | Family::Kotlin => &NO_TABLE,
        Family::Go => &GO,
    }
}

/// Wrapper types removed before a method call (pointers and owning handles).
const DEREF: &[&str] = &[
    "Box", "Arc", "Rc", "Ref", "RefMut", "MutexGuard", "RwLockReadGuard", "RwLockWriteGuard", "unique_ptr", "shared_ptr",
    "Ptr", "Pin",
    "LazyLock",
];
/// Wrapper types a method call never sees through: removed only by `?`, `unwrap`… or the language's equivalent.
const OPTIONAL: &[&str] = &["Option", "Result", "Optional", "LockResult", "TryLockResult", "io::Result"];
/// Interior-mutability and lock wrappers: removed by the access method.
const LOCKS: &[&str] = &["Mutex", "RwLock", "RefCell", "Cell", "OnceLock", "OnceCell"];
const UNWRAP: &[&str] = &["unwrap", "expect", "unwrap_or_default", "unwrap_or", "unwrap_or_else", "unwrap_unchecked", "get", "orElseThrow", "orElse"];
const LOCK_ACCESS: &[&str] = &["lock", "read", "write", "try_lock", "try_read", "try_write", "borrow", "borrow_mut", "get_mut", "blocking_lock", "blocking_read", "blocking_write"];
const KEEP: &[&str] = &["clone", "to_owned", "as_ref", "as_mut", "as_deref", "as_deref_mut", "by_ref", "borrow"];
const NOT_TYPES: &[&str] = &[
    "auto", "var", "val", "let", "const", "void", "Self", "self", "any", "unknown", "object", "Object", "never", "None",
    "dynamic", "_", "impl",
];

/// A receiver type: a repository type name (resolved to a node when unique) inside optional wrappers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Ty {
    pub(crate) name: String,
    qualifier: String,
    wraps: Vec<String>,
    node: Option<NodeId>,
    /// A type name used as a value (`T.f()`, `T::f()`): static members only.
    is_static: bool,
    /// The type is `Self`: the owner of the item the text belongs to.
    is_self: bool,
    /// Generic arguments as written (iterator items, collection elements, tuple components).
    args: Vec<String>,
    /// (path, crate root) where `args` are written: they are resolved there.
    at: Option<(String, String)>,
    /// the owning handle the type is reached through (`std::unique_ptr<T>`, `Arc<T>`).
    handle: Handle,
}

/// The outermost handle of a type. Two types reached through different handles are still the same type.
#[derive(Clone, Debug, Default)]
struct Handle(Option<&'static str>);

impl PartialEq for Handle {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Handle {}
impl std::hash::Hash for Handle {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// Methods Rust's handles have themselves: the lookup finds them before it dereferences to the content.
const HANDLE_METHODS: &[&str] = &["clone", "as_ref", "as_mut", "borrow", "borrow_mut", "to_owned", "eq", "ne", "cmp", "partial_cmp", "into", "try_into"];

impl Ty {
    fn named(name: &str) -> Self {
        Ty { name: name.to_owned(), qualifier: String::new(), wraps: Vec::new(), node: None, is_static: false, is_self: false, args: Vec::new(), at: None, handle: Handle(None) }
    }
}

/// Rust iterator traits (`Item = X`), sequences (element `T`), maps (`(K, V)`), tuples.
const ITERATORS: &[&str] = &["Iterator", "DoubleEndedIterator", "ExactSizeIterator", "IntoIterator"];
const SEQUENCES: &[&str] = &["Vec", "VecDeque", "HashSet", "BTreeSet", "IndexSet", "BinaryHeap", "LinkedList", "[]"];
const MAPS: &[&str] = &["HashMap", "BTreeMap", "IndexMap"];
const TUPLE: &str = "()";
/// a map entry (`m.entry(k)`), with the map's key and value types; never a repository name.
const MAP_ENTRY: &str = "#entry";
/// an anonymous Go struct (`[]struct{ cmd *Command }{…}`), its field list as the argument.
const GO_STRUCT: &str = "#struct";
/// an entry of a `DashMap` iteration (`RefMulti`/`RefMutMulti`): `key()`, `value()`.
const DASH_REF: &str = "DashMapRef";
/// Adapters that keep the item; `enumerate` pairs it with its index; these return one item as `Option`.
const KEEP_ITEM: &[&str] = &["filter", "rev", "skip", "take", "cloned", "copied", "peekable", "step_by", "skip_while", "take_while", "inspect", "by_ref", "fuse", "chain"];
const ONE_ITEM: &[&str] = &["max", "min", "next", "find", "last", "nth", "max_by_key", "min_by_key", "max_by", "min_by", "next_back", "first"];
/// Adapters whose first closure parameter is the item (`retain`, `sort_by_key` on a sequence).
const ITEM_CLOSURES: &[&str] = &["filter", "find", "map", "for_each", "any", "all", "position", "find_map", "filter_map", "flat_map", "take_while", "skip_while", "inspect", "max_by_key", "min_by_key", "try_for_each", "map_while", "retain", "sort_by_key", "partition", "fold", "try_fold"];

/// C++ standard containers: sequences (element = first argument) and maps (mapped value = second argument).
const CPP_SEQUENCES: &[&str] = &["vector", "deque", "array", "span", "list", "set", "unordered_set", "multiset"];
const CPP_MAPS: &[&str] = &["map", "unordered_map", "multimap", "unordered_multimap"];

/// standard collections by name, one list for every language of the pass (also the names a C++ repository gives
/// its own templates): their element (last argument) or mapped value (second argument) is written where the collection
/// type is.
const LIB_SEQUENCES: &[&str] = &["List", "ArrayList", "Set", "TreeSet", "LinkedHashSet", "SortedSet", "NavigableSet", "Collection", "Iterable",
    "Queue", "Deque", "ArrayDeque", "PriorityQueue", "Stack", "CopyOnWriteArrayList", "MutableList", "MutableSet", "MutableCollection", "Sequence",
    "Array", "ReadonlyArray", "IEnumerable", "IList", "ICollection", "IReadOnlyList", "IReadOnlyCollection", "ISet", "list", "set", "frozenset",
    "Iterator", "ListIterator", "Stream",
    // a Go channel (`<-c`, `range c`)
    "chan",
    // a holder of one value (`get()` is the value; it is never iterated)
    "AtomicReference"];
const LIB_MAPS: &[&str] = &["Map", "TreeMap", "LinkedHashMap", "ConcurrentHashMap", "SortedMap", "NavigableMap", "EnumMap", "IdentityHashMap",
    "WeakHashMap", "MutableMap", "Dictionary", "IDictionary", "IReadOnlyDictionary", "dict", "Dict", "Mapping", "MutableMapping", "Record"];
/// Methods that return one element of a sequence (or the mapped value of a map), in the languages above and C++.
const LIB_ONE: &[&str] = &["get", "getFirst", "getLast", "first", "last", "firstOrNull", "lastOrNull", "single", "singleOrNull", "elementAt",
    "front", "back", "at", "peek", "peekFirst", "peekLast", "poll", "pollFirst", "pollLast", "pop", "element", "remove", "removeFirst",
    "removeLast", "next", "getOrNull", "getValue", "ElementAt", "First", "Last", "FirstOrDefault", "LastOrDefault", "Single", "shift"];

fn structural(ty: &Ty) -> bool {
    // (a repository class named like a library collection is the class, see `placed`)
    if ty.node.is_some() {
        return false;
    }
    if ty.args.is_empty() && ty.name != TUPLE {
        // a collection or iterator name without arguments is a repository class (`leveldb::Iterator`)
        return false;
    }
    ITERATORS.contains(&ty.name.as_str()) || SEQUENCES.contains(&ty.name.as_str()) || MAPS.contains(&ty.name.as_str()) || ty.name == TUPLE
        || CPP_SEQUENCES.contains(&ty.name.as_str()) || CPP_MAPS.contains(&ty.name.as_str())
        // a library collection name only with its arguments: `Iterator` alone is a repository class (C++ leveldb)
        || (LIB_SEQUENCES.contains(&ty.name.as_str()) || LIB_MAPS.contains(&ty.name.as_str())) && !ty.args.is_empty()
        || ty.name == "pair" && ty.args.len() == 2
        || ty.name == "DashMap" && ty.args.len() >= 2
        || ty.name == DASH_REF && ty.args.len() == 2
        || ty.name == GO_STRUCT && ty.args.len() == 1
        // the iterators of `for … := range`
        || matches!(ty.qualifier.as_str(), "iter.Seq" | "iter.Seq2")
        || ty.name == MAP_ENTRY && ty.args.len() == 2
}

/// (key, element) written type texts of a collection outside Rust's iterator model: a sequence
/// yields its element, a map its mapped value (with the key).
fn element_texts(ty: &Ty) -> Option<(Option<String>, String)> {
    if !ty.wraps.is_empty() {
        return None;
    }
    let name = ty.name.as_str();
    if ty.args.is_empty() {
        return None;
    }
    if SEQUENCES.contains(&name) || CPP_SEQUENCES.contains(&name) || LIB_SEQUENCES.contains(&name) {
        let element = if CPP_SEQUENCES.contains(&name) { ty.args.first() } else { ty.args.last() };
        return Some((None, element?.clone()));
    }
    if (MAPS.contains(&name) || CPP_MAPS.contains(&name) || LIB_MAPS.contains(&name)) && ty.args.len() >= 2 {
        return Some((Some(ty.args[0].clone()), ty.args[1].clone()));
    }
    None
}

/// The tuple components of `(A, B)`, top-level commas only.
fn tuple_parts(text: &str) -> Option<Vec<String>> {
    let inner = text.trim().strip_prefix('(')?.strip_suffix(')')?;
    let (mut depth, mut start, mut parts) = (0i32, 0usize, Vec::new());
    for (i, c) in inner.char_indices() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(inner[start..i].trim().to_owned());
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = inner[start..].trim();
    if !last.is_empty() {
        parts.push(last.to_owned());
    }
    (parts.len() >= 2).then_some(parts)
}

fn split_generic(text: &str) -> (&str, Vec<&str>) {
    let open = text.find(['<', '[']);
    let Some(open) = open else { return (text, Vec::new()) };
    let close = text.rfind(['>', ']']).filter(|c| *c > open).unwrap_or(text.len());
    let inner = &text[open + 1..close];
    let mut args = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, c) in inner.char_indices() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                args.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(inner[start..].trim());
    (text[..open].trim(), args)
}

thread_local! {
    /// the language of the types being read: `Box`, `Ref`, `Cell`, `Result`… are pointers, locks and
    /// wrappers of one language and ordinary classes in the others. Without one every name keeps its wrapper meaning.
    static TYPES_OF: std::cell::Cell<Option<Family>> = const { std::cell::Cell::new(None) };
}

/// The names [`DEREF`], [`OPTIONAL`] and [`LOCKS`] hold are wrappers in the language being read.
fn wrapper_of_language(name: &str) -> bool {
    match TYPES_OF.get() {
        None => true,
        Some(Family::Rust) => !matches!(name, "unique_ptr" | "shared_ptr" | "Ptr" | "Optional"),
        Some(Family::Cpp) => matches!(name, "unique_ptr" | "shared_ptr" | "Ptr"),
        Some(Family::Go | Family::Java | Family::CSharp | Family::Kotlin) => false,
    }
}

/// The receiver type a written type stands for, or `None` for primitives, collections and unknown forms.
pub(crate) fn parse_type(text: &str) -> Option<Ty> {
    let mut t = text.trim().trim_start_matches(':').trim();
    if let Some(stripped) = t.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        t = stripped;
    }
    // an anonymous Go struct type keeps its field list
    if let Some(body) = t.strip_prefix("struct").map(str::trim_start).and_then(|r| r.strip_prefix('{')).and_then(|r| r.trim_end().strip_suffix('}')) {
        return Some(Ty { args: vec![body.trim().to_owned()], ..Ty::named(GO_STRUCT) });
    }
    // `import('./m').T` names `T` of a repository module
    if let Some(rest) = t.strip_prefix("import(") {
        t = rest.split_once(").").map(|(_, r)| r.trim())?;
    }
    // TS unions with null/undefined, nullable suffixes
    // `chan T`, `<-chan T`, `chan<- T`
    if let Some(item) = t.strip_prefix("<-chan ").or_else(|| t.strip_prefix("chan<- ")).or_else(|| t.strip_prefix("chan ")) {
        return Some(Ty { args: vec![item.trim().to_owned()], ..Ty::named("chan") });
    }
    if t.contains('|') {
        let parts: Vec<&str> = t.split('|').map(str::trim).filter(|p| !matches!(*p, "null" | "undefined" | "None")).collect();
        if parts.len() != 1 {
            return None;
        }
        t = parts[0];
    }
    loop {
        let before = t;
        for prefix in ["&mut ", "&'static ", "&", "*", "mut ", "const ", "volatile ", "struct ", "class ", "typename ", "dyn ", "impl ", "final ", "readonly ", "ref ", "in ", "out ",
            // declaration specifiers kept in C++ return types
            "virtual ", "static ", "inline ", "constexpr ", "explicit ", "friend ", "extern ", "mutable "] {
            if let Some(rest) = t.strip_prefix(prefix) {
                t = rest.trim_start();
            }
        }
        // `&'a T`, `&'a mut T` (the `&` is already gone here)
        if t.starts_with("&'") || t.starts_with('\'') {
            t = t.split_once(' ').map(|(_, rest)| rest.trim_start())?;
        }
        for suffix in ["*", "&", "?", "!!", " const", "const", "!"] {
            if let Some(rest) = t.strip_suffix(suffix) {
                t = rest.trim_end();
            }
        }
        if t == before {
            break;
        }
    }
    // a repository type already resolved, written by its node (`#node:<id>:<name>`)
    if let Some(rest) = t.strip_prefix("#node:") {
        let (id, name) = rest.split_once(':')?;
        let id = id.parse().ok()?;
        return Some(Ty { node: Some(id), ..Ty::named(name.trim()) });
    }
    if let Some(parts) = tuple_parts(t) {
        let mut ty = Ty::named(TUPLE);
        ty.args = parts;
        return Some(ty);
    }
    if let Some(element) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')).filter(|e| !e.contains(';')) {
        let mut ty = Ty::named("[]");
        ty.args = vec![element.trim().to_owned()];
        return Some(ty);
    }
    // Go `[]T`, `[N]T`, `map[K]V`; TS `T[]`
    if let Some(rest) = t.strip_prefix('[').and_then(|r| r.split_once(']')).filter(|(n, _)| n.trim().chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')).map(|(_, r)| r.trim()) {
        if !rest.is_empty() {
            let mut ty = Ty::named("[]");
            ty.args = vec![rest.to_owned()];
            return Some(ty);
        }
    }
    if let Some(rest) = t.strip_prefix("map[") {
        let (mut depth, mut close) = (1i32, None);
        for (i, c) in rest.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close?;
        let mut ty = Ty::named("map");
        ty.args = vec![rest[..close].trim().to_owned(), rest[close + 1..].trim().to_owned()];
        return Some(ty);
    }
    if let Some(element) = t.strip_suffix("[]").map(str::trim).filter(|e| !e.is_empty() && !e.ends_with('[')) {
        let mut ty = Ty::named("[]");
        ty.args = vec![element.to_owned()];
        return Some(ty);
    }
    if t.is_empty() || t.starts_with('[') || t.starts_with('(') || t.ends_with(']') && !t.contains('[') {
        return None;
    }
    // `A<K>::B<V>`: the template arguments of the enclosing scopes are dropped, those of the last segment kept
    let unscoped;
    let t = {
        let (mut depth, mut last) = (0i32, None);
        let bytes = t.as_bytes();
        for (i, c) in t.char_indices() {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                ':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => last = Some(i),
                _ => {}
            }
        }
        match last {
            Some(i) if t[..i].contains('<') => {
                unscoped = format!("{}::{}", strip_groups(&t[..i]).replace(' ', ""), &t[i + 2..]);
                unscoped.as_str()
            }
            _ => t,
        }
    };
    let (head, args) = split_generic(t);
    if head.ends_with("[]") || t.ends_with("[]") {
        return None;
    }
    let simple = head.rsplit("::").next()?.rsplit('.').next()?.trim();
    if simple.is_empty() || !simple.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    if let Some(handle) = DEREF.iter().find(|h| **h == simple && wrapper_of_language(simple)) {
        let mut inner = parse_type(args.first()?)?;
        // `Arc<Mutex<T>>`: the content is reached through the lock, never by the handle's own methods
        inner.handle = Handle(inner.wraps.is_empty().then_some(*handle));
        return Some(inner);
    }
    // a wrapper name without arguments (`port::Mutex`) is an ordinary type
    if (OPTIONAL.contains(&simple) || LOCKS.contains(&simple)) && !args.is_empty() && wrapper_of_language(simple) {
        let mut inner = parse_type(args.first()?)?;
        inner.wraps.insert(0, simple.to_owned());
        return Some(inner);
    }
    if simple == "Self" {
        let mut ty = Ty::named("Self");
        ty.is_self = true;
        return Some(ty);
    }
    if NOT_TYPES.contains(&simple) || simple.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut ty = Ty::named(simple);
    ty.qualifier = head.to_owned();
    ty.args = args.iter().map(|a| a.to_string()).filter(|a| !a.starts_with('\'')).collect();
    Some(ty)
}

/// A repository type.
#[derive(Clone, Debug)]
struct TypeFact {
    id: NodeId,
    name: String,
    qualified: String,
    path: String,
    crate_root: String,
    line_start: usize,
    /// last line (0 unknown): homonym local classes of one file
    line_end: usize,
    is_interface: bool,
    /// Rust: the modules (and functions) of the file around the declaration
    module: String,
    /// C++: the simple name of the class this type is declared in (`SkipList::Iterator` → `SkipList`).
    enclosing: Option<String>,
}

#[derive(Clone, Debug)]
struct MethodFact {
    id: NodeId,
    name: String,
    path: String,
    crate_root: String,
    arity: Option<usize>,
    return_type: Option<String>,
    is_signature: bool,
    is_virtual: bool,
    /// Rust: the modules and functions of the file around its header and body
    module: String,
    /// `= delete`, never a call target
    is_deleted: bool,
    /// first line of the definition (1-based), to find its syntax again
    line: Option<usize>,
    /// C++: the qualified scope that declares the method, template arguments removed
    /// (`leveldb::SkipList<K, C>::Iterator::Prev` → `leveldb::SkipList::Iterator`).
    scope: Option<String>,
    /// parameter types as written, when the parser records them.
    param_types: Option<Vec<String>>,
    /// C++ default arguments (calls may pass fewer) and internal linkage (`static`, anonymous
    /// namespace: visible in its file only).
    defaults: usize,
    internal: bool,
    /// Rust: part of an `impl Trait for T`, and the visibility and `self` kind of the header
    rust_trait_impl: bool,
    rust_header: Option<RustHeader>,
}

/// Where a type is written: the file, and its crate root; for Rust followed by the scope in the file.
type Place = (String, String);
const SCOPE_MARK: char = '\u{1}';

fn place(path: &str, crate_root: &str, module: &str) -> Place {
    (path.to_owned(), if module.is_empty() { crate_root.to_owned() } else { format!("{crate_root}{SCOPE_MARK}{module}") })
}

/// The crate root and the scope of the second part of a [`Place`].
fn place_scope(root: &str) -> (&str, &str) {
    root.split_once(SCOPE_MARK).unwrap_or((root, ""))
}

impl TypeFact {
    fn place(&self) -> Place {
        place(&self.path, &self.crate_root, &self.module)
    }
}

impl MethodFact {
    fn place(&self) -> Place {
        place(&self.path, &self.crate_root, &self.module)
    }
}

/// what a Rust method header says about method probing: its visibility (`pub`, `pub(crate)`,
/// `pub(super)`, `pub(in …)` as `pub(in)`, empty when private) and its receiver (`self`/`mut self` 0, `&self` 1,
/// `&mut self` 2; `None` for an explicit `self: T` or no `self`).
#[derive(Clone, Debug, PartialEq)]
struct RustHeader {
    visibility: String,
    receiver: Option<u8>,
}

/// `type N<P…> = target;` of a Rust file.
#[derive(Clone, Debug)]
struct RustAlias {
    target: String,
    parameters: Vec<String>,
    /// (its scope is where the target is written)
    at: Place,
}

/// Graph facts shared by every file.
#[derive(Default)]
pub(crate) struct Facts {
    types: HashMap<(Family, String), Vec<TypeFact>>,
    type_of_id: HashMap<NodeId, (Family, String)>,
    methods: HashMap<(Family, String), Vec<MethodFact>>,
    /// Rust methods by simple name: (owner, part of a trait impl, fact).
    rust_by_name: HashMap<String, Vec<(String, bool, MethodFact)>>,
    /// Free functions by family and name (constructor and implicit-member shadowing, free return types).
    functions: HashMap<(Family, String), Vec<MethodFact>>,
    supers: HashMap<NodeId, Vec<NodeId>>,
    /// file names of the headers some C/C++ file `#include`s
    cpp_included: HashSet<String>,
    /// The names of C++ functions that are also declared in another scope, or as a class, alias, field or macro: a call of one
    /// decided by an earlier resolver is judged again.
    cpp_shared: HashSet<String>,
    /// the type aliases of Go packages (`type Item = lib.Node`): (directory, name) → (target, file)
    go_aliases: HashMap<(String, String), (String, String)>,
    /// the interfaces a Go interface embeds, as written
    go_embedded: HashMap<NodeId, Vec<String>>,
    /// the type parameters of the C++ function templates
    cpp_function_parameters: HashMap<NodeId, Vec<String>>,
    /// see [`Facts::cpp_names`]
    cpp_file_scopes: HashMap<String, HashSet<String>>,
    cpp_usings: HashMap<String, HashSet<(String, String)>>,
    cpp_macros: HashMap<String, Vec<(String, usize)>>,
    cpp_templates: HashSet<NodeId>,
    /// every name a class body declares
    cpp_member_names: HashMap<NodeId, Vec<String>>,
    cpp_foreign_bases: HashMap<NodeId, Vec<String>>,
    cpp_member_usings: HashMap<NodeId, Vec<String>>,
    /// the specializations of each class template: (class, (arguments as written, own template parameters))
    cpp_specialized: HashMap<String, Vec<(NodeId, (String, Vec<String>))>>,
    /// the simple names of the C++ enumerations
    /// simple name -> the namespaces (or classes) that declare an enumeration of that name
    cpp_enums: HashMap<String, HashSet<String>>,
    /// the names of the C++ member functions.
    cpp_methods: HashSet<String>,
    /// Field types read from the graph (C++ fields are `Variable` nodes with `type_annotation`).
    graph_fields: HashMap<(Family, String, String), Vec<String>>,
    /// Names of the repository's `macro_rules!` (they shadow the known macros).
    rust_macros: HashSet<String>,
    /// the Rust type aliases
    rust_aliases: HashMap<NodeId, RustAlias>,
    /// the Rust files of the graph and their crate roots.
    rust_files: HashMap<String, String>,
    /// the underlying type written for a Go defined type, and its file.
    go_underlying: HashMap<NodeId, (String, String)>,
    /// the module tree, the `use` bindings and the macros (None without Rust files)
    rust_paths: Option<crate::watcher::rust_bindings::RustPaths>,
    /// the names of the free Rust functions (`use m::f as g` calls `f` by another)
    rust_function_names: HashMap<NodeId, String>,
    /// the package clause of each Go file
    go_packages: HashMap<String, String>,
    go_builds: crate::watcher::go_bindings::Builds,
    /// the packages each Go file imports, by the name it uses (None: another module).
    go_imports: HashMap<String, HashMap<String, Option<String>>>,
    /// Rust `impl Trait for T`: the trait names of each type name (the methods of the impl carry `rust_impl_trait`),
    /// for the traits whose `Implements` edge could not be drawn (another crate).
    /// (trait type as written, path and crate root of the impl, where that name is resolved).
    rust_impls: HashMap<String, HashSet<(Ty, String, String)>>,
    /// C++ type aliases (`typedef X N;`, `using N = X;`) by simple name: (enclosing class, aliased type, path).
    cpp_aliases: HashMap<String, Vec<(Option<String>, String, String)>>,
    /// the node of each C++ alias, by simple name: (enclosing class, target, path, node).
    cpp_alias_nodes: HashMap<String, Vec<(Option<String>, String, String, NodeId)>>,
    /// the `EnumVariant` nodes contained by each enum node: (enum, variant name) → variant nodes.
    enum_variants: HashMap<(NodeId, String), Vec<NodeId>>,
}

/// C++: the class scope of a member function node (`ns::T<K>::U::m` → `ns::T::U`), when it is a member.
fn caller_scope(node: &GraphNode) -> Option<String> {
    let qualified = node.properties.get_string("qualified_name")?;
    let name = node.properties.get_string("name")?;
    let simple = name.rsplit("::").next()?;
    let scope = cpp_scope(qualified.strip_suffix(simple)?.trim_end_matches(':'));
    (!scope.is_empty()).then_some(scope)
}

fn owner_of(node: &GraphNode) -> Option<String> {
    for key in ["parent_class", "owner"] {
        if let Some(owner) = node.properties.get_string(key).filter(|s| !s.is_empty()) {
            return parse_type(owner).map(|t| t.name).or_else(|| Some(owner.rsplit([':', '.']).next()?.to_owned()));
        }
    }
    // C++ out-of-line definitions carry the qualified name as `name` (`ns::T::m`, `T<K, C>::m`): the owner is the
    // last scope before the simple name, generic arguments removed
    let qualified = node.properties.get_string("qualified_name")?;
    let name = node.properties.get_string("name")?;
    let simple = name.rsplit("::").next()?.rsplit('.').next()?;
    // `namespace Draw { int one(int); }`: the scope the header does not write is a namespace,
    // whatever its first letter
    if node.properties.get_string("language") == Some("cpp") && qualified.contains("::") {
        let header = node.properties.get_string("signature").unwrap_or("").split('{').next().unwrap_or("");
        let written = header.match_indices(simple).any(|(i, _)| header[..i].trim_end().ends_with("::"));
        if !header.is_empty() && header.contains(simple) && !written {
            return None;
        }
    }
    let prefix = qualified.strip_suffix(simple)?.trim_end_matches([':', '.']);
    // template arguments of any scope are dropped (`SkipList<K>::Iterator` → `Iterator`)
    let owner = parse_type(&strip_groups(prefix)).map(|t| t.name)?;
    (!owner.is_empty() && owner.chars().next()?.is_uppercase()).then_some(owner)
}

/// Standard container iterator member types.
const CPP_ITERATOR_KINDS: &[&str] = &["iterator", "const_iterator", "reverse_iterator", "const_reverse_iterator"];

/// A call with `n` arguments fits the parameter count, C++ default arguments included.
fn arity_fits(m: &MethodFact, n: usize) -> bool {
    // `f(Logger*, const char*, ...)` takes its fixed parameters and any more
    // (likewise `f(Types... values)`)
    if let Some(params) = m.param_types.as_ref().filter(|p| p.last().is_some_and(|l| l.trim().ends_with("..."))) {
        return n + m.defaults >= params.len() - 1;
    }
    m.arity.is_some_and(|a| a == n || (n < a && a - n <= m.defaults))
}

/// what is known of an argument's static type.
#[derive(Clone, Debug)]
enum ArgType {
    /// A type name (primitive, `String`, `Class`, `[]`, or a repository type with its node).
    Named(String, Option<NodeId>),
    Null,
    Unknown,
}

enum Fit {
    Yes,
    Maybe,
    No,
}

fn simple_type(written: &str) -> String {
    let t = written.trim().trim_start_matches("final ").trim_start_matches("const ").trim_start_matches("struct ");
    let t = t.split('<').next().unwrap_or(t);
    let t = t.trim_end_matches(['&', '*', ' ']).trim_end_matches("[]").trim_end_matches(" const").trim();
    t.rsplit(['.', ':']).next().unwrap_or(t).trim().to_owned()
}

/// Whether a written name is an arithmetic type.
fn is_primitive(name: &str) -> bool {
    matches!(name, "boolean" | "bool" | "byte" | "sbyte" | "int8_t" | "uint8_t" | "short" | "int16_t" | "uint16_t" | "char" | "int" | "int32_t" | "uint32_t" | "unsigned"
        | "long" | "int64_t" | "uint64_t" | "size_t" | "float" | "double")
}

pub(crate) fn arity_of(node: &GraphNode) -> Option<usize> {
    let Some(list) = node.properties.get_string_list_compat("parameters") else {
        // parsers that omit an empty parameter list: `T()`, `T(void)` in the signature
        let signature = node.properties.get_string("signature")?;
        let name = node.properties.get_string("name")?;
        let name = name.rsplit("::").next().unwrap_or(name);
        let after = &signature[signature.find(&format!("{name}("))? + name.len() + 1..];
        let inside = after.split(')').next()?.trim();
        return (inside.is_empty() || inside == "void").then_some(0);
    };
    Some(list.iter().filter(|p| !matches!(p.as_str(), "self" | "&self" | "&mut self" | "mut self" | "this")).count())
}

/// Where a name is looked up from: the caller's file, crate and family.
#[derive(Clone)]
struct Ctx {
    family: Family,
    path: String,
    crate_root: String,
}

/// The decision for one site.
#[derive(Debug, PartialEq)]
pub(crate) enum Decision {
    Edge(NodeId, &'static str),
    Typed(String, &'static str),
    /// every target of a call the program may make, none provable alone (`cfg_alternative`: one
    /// definition per build configuration; `dispatch`: one method per class the receiver may be)
    Alternatives(Vec<NodeId>, &'static str),
}

/// A declared name: its written type and/or its initial value.
#[derive(Clone)]
struct Decl<'t> {
    name: String,
    ty: Option<String>,
    value: Option<Node<'t>>,
    /// `T x(…)` / `T x{…}`: the value constructs the written type.
    constructs: bool,
}

/// The call shape of a site.
#[derive(Debug)]
enum Shape<'t> {
    Method { receiver: Node<'t>, name: String, arity: usize },
    Free { name: String, arity: usize },
    Path { qualifier: String, name: String, arity: usize },
    New { ty: String, arity: usize },
}


/// A parsed source file.
struct Source {
    tree: Tree,
    bytes: Vec<u8>,
    /// what the `context(…)` clauses of a Kotlin source declare.
    contexts: Vec<codegraph_kotlin::context::Context>,
    /// where the guards of the `when` branches start.
    guards: Vec<usize>,
}

/// the passes that read a tree again go from a node to those around it, and
/// each step up costs the depth of the node: on a tree of a million levels (a table of commas) that never ends. Such a file keeps what
/// its parser read.
pub(crate) fn readable(tree: &Tree) -> bool {
    const DEEPEST: usize = 20_000;
    let mut cursor = tree.walk();
    let mut depth = 0usize;
    loop {
        if cursor.goto_first_child() {
            depth += 1;
            if depth > DEEPEST {
                return false;
            }
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return true;
            }
            depth -= 1;
        }
    }
}

fn parse(f: Family, path: &str) -> Option<Source> {
    read(f, path).filter(|source| source.bytes.len() < 1 << 16 || readable(&source.tree))
}

fn read(f: Family, path: &str) -> Option<Source> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    // the tree the parser read, also of a source with syntax errors
    if matches!(f, Family::Rust | Family::Go) {
        let bytes = match String::from_utf8(bytes) {
            Ok(source) if f == Family::Go => {
                let tree = codegraph_go::read_tree(&source)?;
                return Some(Source { tree, bytes: source.into_bytes(), contexts: Vec::new(), guards: Vec::new() });
            }
            Ok(source) => {
                let (tree, read) = codegraph_rust::read_tree(&source)?;
                return Some(Source { tree, bytes: read.unwrap_or(source).into_bytes(), contexts: Vec::new(), guards: Vec::new() });
            }
            Err(invalid) => invalid.into_bytes(),
        };
        return parse_bytes(f, bytes);
    }
    parse_bytes(f, bytes)
}

fn parse_bytes(f: Family, bytes: Vec<u8>) -> Option<Source> {
    parse_as(f, bytes, true)
}

/// `raw`: the text is the one of the file; false for a C# text the parser has already prepared.
fn parse_as(f: Family, bytes: Vec<u8>, raw: bool) -> Option<Source> {
    // the C++ parser's annotation blanking, offsets unchanged
    let blanked = (f == Family::Cpp).then(|| std::str::from_utf8(&bytes).ok().and_then(codegraph_cpp::blank_annotations)).flatten();
    let bytes = blanked.map_or(bytes, String::into_bytes);
    // the text the C# parser read (branches of `#if` blanked, offsets unchanged)
    let bytes = if f == Family::CSharp && raw { std::str::from_utf8(&bytes).ok().map(|s| codegraph_csharp::prepared_text(s).into_owned().into_bytes()).unwrap_or(bytes) } else { bytes };
    let (bytes, contexts, guards) = match (f == Family::Kotlin).then(|| std::str::from_utf8(&bytes).ok().map(codegraph_kotlin::context::prepare)).flatten() {
        Some(p) => (p.text.into_owned().into_bytes(), p.contexts, p.guards),
        None => (bytes, Vec::new(), Vec::new()),
    };
    let mut parser = Parser::new();
    parser.set_language(&grammar(f)).ok()?;
    let tree = parser.parse(&bytes, None)?;
    Some(Source { tree, bytes, contexts, guards })
}

/// the `#[cfg(…)]` predicates written on the Rust function defined at `line` and on the items around
/// it (`mod`, `impl`, `trait`), outermost first; None when no function starts there.
pub(crate) fn rust_cfg_gates(root: Node, src: &[u8], line: usize) -> Option<Vec<String>> {
    let func = function_at_line(root, line)?;
    let mut gates = Vec::new();
    let mut n = Some(func);
    while let Some(item) = n {
        if matches!(item.kind(), "function_item" | "mod_item" | "impl_item" | "trait_item") {
            let mut sibling = item.prev_named_sibling();
            while let Some(attr) = sibling.filter(|a| matches!(a.kind(), "attribute_item" | "line_comment" | "block_comment")) {
                let t: String = text(attr, src).chars().filter(|c| !c.is_whitespace()).collect();
                if let Some(predicate) = t.strip_prefix("#[cfg(").and_then(|r| r.strip_suffix(")]")) {
                    gates.insert(0, predicate.to_owned());
                }
                sibling = attr.prev_named_sibling();
            }
        }
        n = item.parent();
    }
    Some(gates)
}

/// Rust definitions that are build alternatives of one another: each under a `cfg` predicate, no two
/// under the same predicates, all with the same parameter count.
pub(crate) fn rust_cfg_alternatives(defs: &[(String, usize, Option<usize>)]) -> bool {
    if defs.len() < 2 || defs.iter().any(|d| d.2 != defs[0].2) {
        return false;
    }
    let mut seen: Vec<Vec<String>> = Vec::new();
    for (path, line, _) in defs {
        let Some(source) = parse(Family::Rust, path) else { return false };
        let Some(gates) = rust_cfg_gates(source.tree.root_node(), &source.bytes, *line) else { return false };
        if gates.is_empty() || seen.contains(&gates) {
            return false;
        }
        seen.push(gates);
    }
    true
}

/// std/core macros that evaluate their arguments (the Rust parser's list) and well-known crates'
/// macros that do (`serde_json`, `tracing`/`log`, `anyhow`).
pub(crate) const RUST_EVALUATING_MACROS: &[&str] = &[
    "assert", "assert_eq", "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne", "dbg", "eprint", "eprintln",
    "format", "format_args", "panic", "print", "println", "todo", "unimplemented", "unreachable", "vec", "write", "writeln",
    "json", "info", "warn", "error", "debug", "trace", "event", "anyhow", "bail", "ensure", "format_err",
];

/// rewrites `m!(a, b)` of evaluating macros into `   [a, b]` (same length, same lines and columns) so
/// that their arguments parse as expressions; nested invocations are rewritten on the next round.
///
/// `m!(self, "text", f(x))` of a macro of the repository keeps the arguments `own` proves to be expressions
/// of the caller (`          [        f(x)]`).
fn rewrite_rust_macros(mut source: Source, local_macros: &HashSet<String>, own: &dyn Fn(&str, usize, Node, &[u8]) -> Option<Vec<(usize, usize)>>) -> Source {
    for _ in 0..4 {
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        let mut kept: Vec<(usize, usize, Vec<(usize, usize)>)> = Vec::new();
        let mut json_objects: Vec<(usize, usize)> = Vec::new();
        let mut vecs: HashSet<usize> = HashSet::new();
        let mut selects: Vec<(usize, usize, Vec<u8>)> = Vec::new();
        let mut statements: HashSet<usize> = HashSet::new();
        let mut stack = vec![source.tree.root_node()];
        while let Some(n) = stack.pop() {
            if n.kind() == "macro_invocation" {
                let name = n.child_by_field_name("macro").map(|m| last_identifier(text(m, &source.bytes)).to_owned()).unwrap_or_default();
                let tree = named_children(n).into_iter().find(|c| c.kind() == "token_tree");
                // `select! { PAT = FUT => { … } … }` → `{ if let PAT = FUT { … } … }`
                if name == "select" && !local_macros.contains(&name) {
                    if let Some(tree) = tree {
                        if let Some(body) = rewrite_select(&source.bytes, tree.start_byte(), tree.end_byte()) {
                            selects.push((n.start_byte(), tree.start_byte(), body));
                        }
                    }
                    continue;
                }
                if let Some(tree) = tree.filter(|_| local_macros.contains(&name)) {
                    let written = n.child_by_field_name("macro").map_or("", |m| text(m, &source.bytes));
                    if let Some(arguments) = own(written, n.start_position().row + 1, tree, &source.bytes) {
                        kept.push((tree.start_byte() + 1, tree.end_byte().saturating_sub(1), arguments));
                        spans.push((n.start_byte(), tree.start_byte(), tree.end_byte()));
                        if n.parent().is_some_and(|p| p.kind() == "expression_statement" && p.start_byte() == n.start_byte()) {
                            statements.insert(n.start_byte());
                        }
                        continue;
                    }
                }
                let empty = tree.is_some_and(|t| name == "vec" && source.bytes[t.start_byte() + 1..t.end_byte() - 1].iter().all(u8::is_ascii_whitespace));
                if let Some(tree) = tree.filter(|_| !empty && RUST_EVALUATING_MACROS.contains(&name.as_str()) && !local_macros.contains(&name)) {
                    spans.push((n.start_byte(), tree.start_byte(), tree.end_byte()));
                    if name == "vec" {
                        vecs.insert(tree.start_byte());
                    }
                    if n.parent().is_some_and(|p| p.kind() == "expression_statement" && p.start_byte() == n.start_byte()) {
                        statements.insert(n.start_byte());
                    }
                    if name == "json" {
                        json_objects.push((tree.start_byte() + 1, tree.end_byte().saturating_sub(1)));
                    }
                }
                continue;
            }
            stack.extend(named_children(n));
        }
        if spans.is_empty() && selects.is_empty() {
            break;
        }
        let mut invocations: Vec<(usize, usize)> = spans.iter().map(|(start, _, close)| (*start, *close))
            .chain(selects.iter().map(|(start, open, body)| (*start, open + body.len()))).collect();
        let mut bytes = source.bytes.clone();
        for (start, open, body) in selects {
            for b in &mut bytes[start..open] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            bytes[open..open + body.len()].copy_from_slice(&body);
        }
        // `json!({"k": v, "l": [w]})` → `[ [   v,      [w]] ]`: objects become arrays of their values
        for (from, to) in json_objects {
            blank_json_keys(&mut bytes, from, to.min(source.bytes.len()));
        }
        // the other tokens of the invocation become blanks, with a comma between two arguments
        for (from, to, arguments) in kept {
            let mut at = from;
            for (k, (start, end)) in arguments.iter().chain(std::iter::once(&(to, to))).enumerate() {
                for b in &mut bytes[at..*start] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                if k > 0 && k < arguments.len() && at < *start {
                    bytes[at] = b',';
                }
                at = *end;
            }
        }
        for (start, open, close) in spans {
            if close <= open + 1 || close > bytes.len() {
                continue;
            }
            for b in &mut bytes[start..open] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            // a statement macro starts a statement of its own: after a `select! { … }` (no `;`) the array would
            // index the previous expression
            if statements.contains(&start) {
                bytes[start] = b';';
            }
            blank_field_sigils(&mut bytes, open + 1, close - 1);
            bytes[open] = b'[';
            // (`vec![a]` keeps its element type: `   &[a]`; the other macros are no arrays)
            if vecs.contains(&open) && bytes[open - 1] == b' ' {
                bytes[open - 1] = b'&';
            }
            bytes[close - 1] = b']';
        }
        // a rewrite that makes a well-formed file unparsable is dropped, alone (the macro is read as
        // written; `bytes` is the text the tree was read from)
        match parse_bytes(Family::Rust, bytes.clone()) {
            Some(next) if !next.tree.root_node().has_error() || source.tree.root_node().has_error() => source = next,
            _ => {
                invocations.sort_unstable();
                let mut kept = source.bytes.clone();
                if !rewrite_what_parses(&mut kept, &bytes, &invocations) {
                    break;
                }
                let Some(next) = parse_bytes(Family::Rust, kept) else { break };
                source = next;
            }
        }
    }
    source
}

/// Takes into `kept` the rewritten bytes of the ranges with which the text still parses; false when none does.
fn rewrite_what_parses(kept: &mut Vec<u8>, rewritten: &[u8], ranges: &[(usize, usize)]) -> bool {
    if ranges.is_empty() {
        return false;
    }
    let mut candidate = kept.clone();
    for (from, to) in ranges {
        candidate[*from..*to].copy_from_slice(&rewritten[*from..*to]);
    }
    if parse_bytes(Family::Rust, candidate.clone()).is_some_and(|s| !s.tree.root_node().has_error()) {
        *kept = candidate;
        return true;
    }
    if ranges.len() == 1 {
        return false;
    }
    let (left, right) = ranges.split_at(ranges.len() / 2);
    let first = rewrite_what_parses(kept, rewritten, left);
    rewrite_what_parses(kept, rewritten, right) || first
}

/// The evaluation of the sites of one file.
struct Eval<'a> {
    facts: &'a Facts,
    syntax: &'static Syntax,
    ctx: Ctx,
    src: &'a [u8],
    /// Declarations of other files (fields of types), parsed on demand.
    decl_files: &'a std::cell::RefCell<DeclCache>,
    /// The owner type of the enclosing method, when known.
    owner: Option<String>,
    /// C++: the qualified scope of the caller's class (`leveldb::SkipList::Iterator`), template arguments removed.
    owner_scope: Option<String>,
    /// Rust: the modules and functions of the file around the call
    scope: String,
    /// the 1-based line of the call being decided, and its first byte
    line: usize,
    byte: usize,
    /// Nested `type_of` evaluations in progress: bindings typed from expressions (`for`, adapter closures) may refer
    /// back to themselves through other names; past the bound the type is unknown.
    active: std::cell::Cell<usize>,
    /// Results shared by the sites of one file (same source, same facts).
    memo: &'a std::cell::RefCell<FileMemo>,
}


/// Per-file memoisation: expression types (by node and owner).
#[derive(Default)]
struct FileMemo {
    types: HashMap<(usize, Option<String>), Option<Ty>>,
    /// how many evaluations a bound ended; the ones of the current top evaluation it took part in, and their number
    cuts: usize,
    cut_types: HashSet<(usize, Option<String>)>,
    evaluated: usize,
    /// Rust: the first segment of each name the file's top-level `use` declarations bring in (one head per name).
    /// Heads that are `crate`/`self`/`super` or a module the file declares (`mod model;`) are left out.
    rust_uses: Option<HashMap<String, Option<String>>>,
    /// the build alternatives the last member lookup met (`name`, definitions), reset per site
    alternatives: Option<(String, Vec<NodeId>)>,
    /// Go: the types and type parameters declared inside functions: (name, first and last line of the function, the
    /// constraint of a type parameter)
    go_types: Option<std::rc::Rc<Vec<(String, usize, usize, Option<String>)>>>,
    /// Rust: the aliases being followed (two may name each other)
    alias_depth: usize,
    /// C++: the type aliases of the function at hand (its node): name -> what each names
    local_aliases: (usize, HashMap<String, Vec<String>>),
}

/// Bound of nested `type_of` evaluations (stack safety).
const MAX_ACTIVE: usize = 48;

#[derive(Default)]
struct DeclCache {
    rust_names: HashMap<String, std::rc::Rc<RustNames>>,
    /// C++: the names of the template parameters each file declares
    cpp_parameters: HashMap<String, std::rc::Rc<HashSet<String>>>,
    order: Vec<String>,
    files: HashMap<String, Option<Source>>,
    fields: HashMap<NodeId, Vec<(String, Option<String>, Option<String>)>>,
    /// written type of a package-level variable, by (directory, name).
    go_vars: HashMap<(String, String), Option<(String, String)>>,
}

enum Lookup<'t> {
    Found(Decl<'t>),
    /// a binding whose type comes from an iterator item (`for` pattern, adapter closure).
    Typed(Ty),
    Shadowed,
    Missing,
}

/// Edge properties of a resolved site.
/// an edge to one of several targets of one site: their number and why (`cfg_alternative`, `dispatch`).
pub(crate) fn alternative_props(props: PropertyMap, kind: &str, count: usize) -> PropertyMap {
    props.with("call_site_alternatives", count as i64).with("alternative_kind", kind)
}

fn edge_props(site: &Value, site_id: &str, flow: &str) -> PropertyMap {
    let mut props = PropertyMap::new()
        .with("resolver_evidence_version", 1i64)
        .with("resolution_status", "resolved_static")
        .with("resolver", RESOLVER)
        .with("flow", flow)
        .with("call_site_id", site_id)
        .with("resolved_by", "cross_file_resolution")
        .with("is_direct", "true")
        .with("flow_site", serde_json::to_string(site).unwrap_or_default());
    if let Some(line) = site["line"].as_i64() {
        props = props.with("call_site_line", line);
        // in a chain over several lines, that of the called name
        if let Some(name) = site["nameLine"].as_i64().filter(|name| *name != line) {
            props = props.with("call_site_line", name).with("call_site_start_line", line);
        }
    }
    // a call under `#if`
    if site["guarded"].as_bool() == Some(true) {
        props = props.with("conditional", true);
    }
    for (source, destination) in [("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte"), ("endLine", "call_site_end_line"), ("column", "call_site_column"), ("endColumn", "call_site_end_column")] {
        if let Some(value) = site[source].as_i64() {
            props = props.with(destination, value);
        }
    }
    if let Some(raw) = site["rawCallee"].as_str().or_else(|| site["callee"].as_str()) {
        props = props.with("call_site_callee", raw);
    }
    if let Some(kind) = site["kind"].as_str() {
        props = props.with("call_site_kind", kind);
    }
    props
}

fn site_id(site: &Value, path: &str, caller: NodeId, ordinal: usize) -> String {
    site["callSiteId"].as_str().map(str::to_owned).unwrap_or_else(|| {
        format!("{path}:{caller}:{}:{}:{ordinal}", site["line"].as_i64().unwrap_or(0), site["callee"].as_str().unwrap_or(""))
    })
}

/// The qualified class a construction edge binds: the class itself, or the class of the constructor.
fn constructed_class(graph: &CodeGraph, target: NodeId) -> Option<String> {
    let node = graph.get_node(target).ok()?;
    let name = node.properties.get_string("qualified_name").or_else(|| node.properties.get_string("name"))?.replace('.', "::");
    match node.node_type {
        NodeType::Class => Some(name),
        _ => name.rsplit_once("::").map(|(class, _)| class.to_owned()),
    }
}

/// Sites that never take part: a resolver already decided them external or not a call.
fn eligible(site: &Value) -> bool {
    if matches!(site["receiverClass"].as_str(), Some("external_binding" | "builtin" | "standard_library")) {
        return false;
    }
    // `isDirect: false` only means an unproven receiver in several parsers; calls through function values never
    // reach an edge here (only methods declared on the proven type are linked)
    // the C/C++ name lookups the server declared unprovable: a class body it could not
    // read (`class_scope_unproven`, parse errors from undefined macros), an overload set with a function template
    // (`overloaded_template`), a `using` that may bring in another candidate (`using_lookup`): nothing is decided there
    !matches!(site["reason"].as_str(), Some("function_reference" | "indirect" | "shadowed_binding" | "class_scope_unproven"
        | "overloaded_template" | "using_lookup"))
}

/// a method call whose receiver is a local binding (C++ `shadowed_binding`): the pass types
/// the receiver through the scopes itself, so the site takes part; a free call of a shadowed name never does.
fn eligible_receiver(site: &Value) -> bool {
    site["reason"].as_str() == Some("shadowed_binding")
        && !matches!(site["receiverClass"].as_str(), Some("external_binding" | "builtin" | "standard_library"))
}

/// a Rust `indirect` site whose single candidate the resolver named, kept open only for a homonym binding.
fn single_candidate(site: &Value) -> Option<NodeId> {
    let list = site["candidateTargets"].as_array()?;
    // likewise a call written in the arguments of an evaluating macro (`json!`, `format!`, …):
    // the pass sees it as a call only once the macro is rewritten into an expression
    (matches!(site["reason"].as_str(), Some("indirect" | "macro_argument")) && list.len() == 1).then(|| list[0].as_u64()).flatten().map(|id| id as NodeId)
}

/// the free calls earlier C++ resolvers decided on a name the repository declares more than once (another
/// namespace, a class, an alias, a field, a macro) are judged with the scopes, the macros and the argument types in view;
/// the ones that do not hold are open again, for this pass to decide.
fn cpp_recheck(graph: &mut CodeGraph, facts: &Facts) {
    let mut by_file: HashMap<String, Vec<(codegraph::EdgeId, NodeId, NodeId, String)>> = HashMap::new();
    for (id, e) in graph.iter_edges() {
        if e.edge_type != EdgeType::Calls || !e.properties.get_string("resolver").is_some_and(|r| matches!(r, "cpp_local_v1" | "cpp_cross_file_call_v1" | "cpp_ool_free_call_v1" | "cpp_inclass_call_v1")) {
            continue;
        }
        let binding = e.properties.get_string("binding").unwrap_or("");
        if binding.contains("::") || !facts.cpp_shared.contains(binding) {
            continue;
        }
        let Some(path) = graph.get_node(e.source_id).ok().and_then(|n| n.properties.get_string("path")) else { continue };
        by_file.entry(path.to_owned()).or_default().push((id, e.source_id, e.target_id, binding.to_owned()));
    }
    if by_file.is_empty() {
        return;
    }
    let (units, _) = cpp_units_of(graph);
    let mut units = units;
    let cache = std::cell::RefCell::new(DeclCache::default());
    let mut refused = Vec::new();
    TYPES_OF.set(Some(Family::Cpp));
    for (path, edges) in by_file {
        let Some(source) = parse(Family::Cpp, &path) else { continue };
        let root = source.tree.root_node();
        let memo = std::cell::RefCell::new(FileMemo::default());
        for (id, caller_id, target, name) in edges {
            let (Ok(caller), Ok(edge)) = (graph.get_node(caller_id), graph.get_edge(id)) else { continue };
            let p = &edge.properties;
            let site = serde_json::json!({"callee": name, "line": p.get_int("call_site_line"), "column": p.get_int("call_site_column"),
                "endLine": p.get_int("call_site_end_line"), "endColumn": p.get_int("call_site_end_column")});
            let Some(&call) = locate(Family::Cpp, root, &source.bytes, &site).first() else { continue };
            let Some(Shape::Free { name, arity }) = shape(Family::Cpp, call, &source.bytes) else { continue };
            if cpp_macro_replaces(facts, &mut units, &path, &name, call) {
                refused.push(id);
                continue;
            }
            let eval = Eval {
                facts,
                syntax: syntax(Family::Cpp),
                ctx: Ctx { family: Family::Cpp, path: path.clone(), crate_root: String::new() },
                src: &source.bytes,
                decl_files: &cache,
                owner: function_owner(Family::Cpp, call, &source.bytes).or_else(|| owner_of(caller)),
                owner_scope: caller_scope(caller),
                scope: String::new(),
                line: call.start_position().row + 1,
                byte: call.start_byte(),
                active: std::cell::Cell::new(0),
                memo: &memo,
            };
            // (a member of the class: the class that declares it hides nothing from itself)
            let of_class = graph.get_node(target).ok().and_then(|n| n.properties.get_string("qualified_name").or_else(|| n.properties.get_string("name")).and_then(|q| q.rsplit("::").nth(1).map(str::to_owned)))
                .is_some_and(|class| facts.types.contains_key(&(Family::Cpp, class)));
            if !of_class && !eval.cpp_edge_holds(&name, arity, call, target) {
                refused.push(id);
            }
        }
    }
    TYPES_OF.set(None);
    refused.sort_unstable();
    crate::watcher::cpp_bindings::refuse(graph, &refused);
}

/// CPP-12: a function-like macro `name` of the file (written before the call) or of a file it sees replaces the call.
fn cpp_macro_replaces(facts: &Facts, units: &mut crate::watcher::cpp_bindings::TranslationUnits, path: &str, name: &str, call: Node) -> bool {
    let Some(all) = facts.cpp_macros.get(name) else { return false };
    if all.iter().any(|(file, line)| file == path && *line < call.start_position().row + 1) {
        return true;
    }
    let others: Vec<&String> = all.iter().map(|(file, _)| file).filter(|f| *f != path).collect();
    !others.is_empty() && {
        let seen = units.closure(path);
        others.iter().any(|f| seen.contains(*f))
    }
}

/// the open calls of Python, TypeScript and JavaScript, decided from the scopes of the source alone.
fn script_sites(graph: &CodeGraph, scripts: &crate::watcher::script_flow::Scripts, within: impl Fn(&str) -> bool,
    edges: &mut Vec<(NodeId, NodeId, PropertyMap)>, updates: &mut Vec<(NodeId, Vec<Value>, HashSet<usize>)>) {
    use crate::watcher::script_flow::Outcome;
    let mut by_file: HashMap<&str, Vec<(NodeId, &str)>> = HashMap::new();
    for (id, node) in graph.iter_nodes().filter(|(_, n)| n.properties.get_string("language").is_some_and(&within)) {
        if let (Some(path), Some(raw)) = (node.properties.get_string("path"), node.properties.get_string("unresolved_call_sites").filter(|raw| raw.len() > 2)) {
            by_file.entry(path).or_default().push((id, raw));
        }
    }
    let mut files: Vec<_> = by_file.into_iter().collect();
    files.sort_unstable_by_key(|(path, _)| *path);
    for (path, callers) in files {
        if crate::index_operation::quiesce_pending() {
            break;
        }
        for (caller, raw) in callers {
            let mut sites: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
            let mut resolved = HashSet::new();
            let mut changed = false;
            for (ordinal, site) in sites.iter_mut().enumerate() {
                let (targets, flow) = match scripts.decide(path, site) {
                    Outcome::Edge(target, flow) => (vec![target], flow),
                    Outcome::Construct { class, constructor } => (vec![constructor.unwrap_or(class)], "construct"),
                    Outcome::Alternatives(targets, kind) => (targets, kind),
                    Outcome::Typed(ty) => {
                        site["flowType"] = ty.into();
                        site["flowVia"] = "receiver_type".into();
                        changed = true;
                        continue;
                    }
                    Outcome::Blocked | Outcome::Held(_) | Outcome::Unknown => continue,
                };
                let id = site_id(site, path, caller, ordinal);
                for target in &targets {
                    let props = edge_props(site, &id, flow);
                    edges.push((caller, *target, if targets.len() > 1 { alternative_props(props, flow, targets.len()) } else { props }));
                }
                resolved.insert(ordinal);
            }
            if !resolved.is_empty() || changed {
                updates.push((caller, sites, resolved));
            }
        }
    }
}


/// The pass on the callers of the languages `within` accepts; the edges of the others stay.
pub(crate) fn resolve_within(graph: &mut CodeGraph, within: impl Fn(&str) -> bool) -> usize {
    // Recompute from scratch: earlier edges of this pass give their sites back first (sources may have changed).
    // the references to functions used as values are read again from the sources
    let references: Vec<codegraph::EdgeId> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER) && e.properties.get_string("reference_kind") == Some("function_value"))
        .filter(|(_, e)| graph.get_node(e.source_id).ok().and_then(|n| n.properties.get_string("language")).is_none_or(&within))
        .map(|(id, _)| id).collect();
    for id in references {
        let _ = graph.delete_edge(id);
    }
    let previous: Vec<(codegraph::EdgeId, NodeId, String)> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(RESOLVER))
        .filter(|(_, e)| graph.get_node(e.source_id).ok().and_then(|n| n.properties.get_string("language")).is_none_or(&within))
        .filter_map(|(id, e)| Some((id, e.source_id, e.properties.get_string("flow_site")?.to_owned())))
        // (an operator edge gives no site back: the parser records none)
        .collect();
    let mut restore: HashMap<NodeId, Vec<Value>> = HashMap::new();
    for (id, source, site) in previous {
        let _ = graph.delete_edge(id);
        if let Ok(site) = serde_json::from_str::<Value>(&site).map_err(drop).and_then(|s| if s["operator"] == Value::Bool(true) { Err(()) } else { Ok(s) }) {
            restore.entry(source).or_default().push(site);
        }
    }
    // a site a C++ resolver has decided again in this run is not open: two sites would give the edge twice
    // (elsewhere the identity of a site may be the one of the chain it starts)
    let decided: HashSet<(NodeId, String)> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && restore.contains_key(&e.source_id) && e.properties.get_string("resolver").is_some_and(|r| r.starts_with("cpp_")))
        .filter_map(|(_, e)| Some((e.source_id, e.properties.get_string("call_site_id")?.to_owned()))).collect();
    for (id, sites) in restore {
        let sites = sites.into_iter().filter(|s| s["callSiteId"].as_str().is_none_or(|site| !decided.contains(&(id, site.to_owned()))));
        let Ok(node) = graph.get_node(id) else { continue };
        let mut current: Vec<Value> = node.properties.get_string("unresolved_call_sites")
            .and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        for site in sites {
            if !current.iter().any(|c| c["callSiteId"] == site["callSiteId"] && c["line"] == site["line"] && c["callee"] == site["callee"]) {
                current.push(site);
            }
        }
        let names: Vec<String> = {
            let mut names: Vec<String> = node.properties.get_string_list_compat("unresolved_calls").unwrap_or_default();
            for s in &current {
                if let Some(c) = s["callee"].as_str() {
                    if !names.iter().any(|n| n == c) {
                        names.push(c.to_owned());
                    }
                }
            }
            names
        };
        let props = node.properties.clone()
            .with("unresolved_call_sites", serde_json::to_string(&current).unwrap_or_default())
            .with("unresolved_count", names.len().max(current.len()) as i64)
            .with("unresolved_calls", names);
        let _ = graph.update_node_properties(id, props);
    }

    // what the last review took from the Python, TypeScript and JavaScript resolvers
    let script = |language: &str| is_script(language) && within(language);
    crate::watcher::script_flow::restore_reviewed(graph, script);

    let facts = Facts::build(graph);
    if within("cpp") {
        cpp_recheck(graph, &facts);
    }
    // callers with open sites, by file
    let mut by_file: HashMap<(Family, String), Vec<NodeId>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        let Some(f) = node.properties.get_string("language").filter(|l| within(l)).and_then(family) else { continue };
        let Some(path) = node.properties.get_string("path") else { continue };
        let Some(raw) = node.properties.get_string("unresolved_call_sites") else { continue };
        // (the calls a macro writes are nowhere in the file)
        if raw.len() <= 2 || node.properties.get_bool(crate::watcher::cpp_bindings::macro_functions::OF_MACRO) == Some(true) {
            continue;
        }
        by_file.entry((f, path.to_owned())).or_default().push(id);
    }
    let cache = std::cell::RefCell::new(DeclCache::default());
    let mut linked_sites: Option<HashMap<NodeId, Vec<(i64, String, Option<usize>)>>> = None;
    // the C/C++ translation units and the names of the usings each file exports (`*`: a
    // using-directive), built on the first `using_lookup` free call
    let mut cpp_units: Option<(crate::watcher::cpp_bindings::TranslationUnits, HashMap<String, Vec<String>>)> = None;
    let mut cpp_directives: Option<crate::watcher::cpp_bindings::DirectiveIndex> = None;
    // the static evaluator of C#, Kotlin and Java
    let static_files: Vec<(Family, String)> = {
        let mut list: Vec<(Family, String)> = graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile)
            .filter_map(|(_, n)| Some((n.properties.get_string("language").filter(|l| within(l)).and_then(family)?, n.properties.get_string("path")?.to_owned())))
            .filter(|(f, _)| matches!(f, Family::Java | Family::CSharp | Family::Kotlin)).collect();
        list.sort_by(|a, b| a.1.cmp(&b.1));
        list
    };
    let world = (!static_files.is_empty()).then(|| statics::World::new(graph, &within));
    let mut references: Vec<(NodeId, NodeId, PropertyMap)> = Vec::new();
    // Python, TypeScript and JavaScript receivers through the scopes of the source
    let scripts = crate::watcher::script_flow::Scripts::new(graph);
    let mut edges: Vec<(NodeId, NodeId, PropertyMap)> = Vec::new();
    let mut updates: Vec<(NodeId, Vec<Value>, HashSet<usize>)> = Vec::new();
    script_sites(graph, &scripts, script, &mut edges, &mut updates);
    // Java, C# and Kotlin calls are decided by the evaluator alone, those the language resolvers linked too
    let reopened = world.as_ref().map(|world| statics::decide_all(graph, world, &static_files, &mut by_file, &mut edges, &mut updates)).unwrap_or_default();
    let mut files: Vec<_> = by_file.into_iter().collect();
    files.sort_by(|a, b| a.0 .1.cmp(&b.0 .1));
    for ((f, path), callers) in files {
        if crate::index_operation::quiesce_pending() {
            break;
        }
        if matches!(f, Family::Java | Family::CSharp | Family::Kotlin) {
            // decided above; a file without its node in the graph stays as the language resolvers left it
            continue;
        }
        TYPES_OF.set(Some(f));
        let Some(mut source) = parse(f, &path) else { continue };
        // the rewrite (one parse per nesting level) serves only sites inside macro arguments
        let in_macro = |id: &NodeId| graph.get_node(*id).ok()
            .and_then(|n| n.properties.get_string("unresolved_call_sites"))
            .is_some_and(|raw| raw.contains("\"inMacro\":true") || raw.contains("\"macro_argument\""));
        if f == Family::Rust && (callers.iter().any(in_macro) || source.bytes.windows(5).any(|w| w == b"vec![")) {
            source = rewrite_rust_macros(source, &facts.rust_macros, &|name, line, tree, src| rust_own_macro(&facts, &path, name, line, tree, src));
        }
        let root = source.tree.root_node();
        let memo = std::cell::RefCell::new(FileMemo::default());
        for caller_id in callers {
            let Ok(caller) = graph.get_node(caller_id) else { continue };
            let sites: Vec<Value> = caller.properties.get_string("unresolved_call_sites")
                .and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            let mut resolved = HashSet::new();
            let mut changed = false;
            let mut sites_out = sites.clone();
            for (ordinal, site) in sites.iter().enumerate() {
                let visible = (f == Family::Rust).then(|| single_candidate(site)).flatten()
                    .filter(|id| graph.get_node(*id).is_ok_and(|n| n.node_type == NodeType::Function && n.properties.get_bool("is_signature") != Some(true)));
                let receiver_only = eligible_receiver(site);
                // a Rust `indirect` free call takes part, decided only by the module rules
                let indirect_rs = f == Family::Rust && site["reason"].as_str() == Some("indirect");
                // a `using_lookup` construction `T(…)` whose name a using-declaration of the file
                // introduces (`using ns::T;`, no using-directive in the file) takes part, bound only to that class
                let using_decl = (f == Family::Cpp && site["reason"].as_str() == Some("using_lookup"))
                    .then(|| cpp_using_declaration(&source.bytes, site["callee"].as_str().unwrap_or(""))).flatten();
                // a `using_lookup` free call when no using of the file or of the files it sees
                // names the callee or is a using-directive: the usings there cannot bring another candidate
                let callee_name = site["callee"].as_str().unwrap_or("");
                let using_free = f == Family::Cpp && site["reason"].as_str() == Some("using_lookup") && using_decl.is_none()
                    && cpp_no_using_of(&source.bytes, callee_name) && {
                        let (units, exported) = cpp_units.get_or_insert_with(|| cpp_units_of(graph));
                        units.visible(&path).is_some_and(|files| !files.iter().any(|file| {
                            exported.get(file).is_some_and(|names| names.iter().any(|n| n == "*" || n == callee_name))
                        }))
                    };
                if site["memberReason"].as_str() == Some(crate::watcher::cpp_bindings::ARGUMENTS_REFUSED) {
                    continue;
                }
                // (a name in the body of a test, which this pass looks up from the class of the test)
                let in_test = f == Family::Cpp && site["reason"] == "using_lookup" && caller.properties.get_bool("cpp_test_body") == Some(true);
                if !eligible(site) && !in_test && visible.is_none() && !receiver_only && !indirect_rs && using_decl.is_none() && !using_free {
                    continue;
                }
                // a free C or C++ name nothing in the repository declares (the macros of a generated parser,
                // thousands in one function) is decided without looking for its syntax
                if f == Family::Cpp && !facts.cpp_knows(site["callee"].as_str().unwrap_or("")) {
                    continue;
                }
                let mut calls = locate(f, root, &source.bytes, site);
                // identical calls of one line without a column are told apart by the order of their sites, the
                // ones an earlier resolver linked included
                if calls.len() > 1 && f == Family::Rust && site["column"].is_null() {
                    let last = |id: &str| id.rsplit(':').next().and_then(|n| n.parse::<usize>().ok());
                    let order = |s: &Value| s["callSiteId"].as_str().and_then(last);
                    let linked = linked_sites.get_or_insert_with(|| {
                        let mut all: HashMap<NodeId, Vec<(i64, String, Option<usize>)>> = HashMap::new();
                        for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Calls) {
                            let p = &e.properties;
                            if let (Some(line), Some(id)) = (p.get_int("call_site_line"), p.get_string("call_site_id")) {
                                all.entry(e.source_id).or_default().push((line, p.get_string("binding").unwrap_or("").to_owned(), last(id)));
                            }
                        }
                        all
                    });
                    let mut same: Vec<Option<usize>> = sites.iter().filter(|s| s["line"] == site["line"] && s["callee"] == site["callee"]).map(order).collect();
                    same.extend(linked.get(&caller_id).into_iter().flatten()
                        .filter(|(line, callee, _)| Some(*line) == site["line"].as_i64() && Some(callee.as_str()) == site["callee"].as_str()).map(|(.., o)| *o));
                    same.sort_unstable();
                    same.dedup();
                    if same.len() == calls.len() && same.iter().all(Option::is_some) {
                        if let Some(k) = same.iter().position(|o| *o == order(site)) {
                            calls.sort_by_key(|n| n.start_byte());
                            calls = vec![calls[k]];
                        }
                    }
                }
                let Some(&call) = calls.first() else { continue };
                // a C++ free call of a shadowed name takes part when nothing of that name is bound at the
                // call (the binding is elsewhere in the function, e.g. a parameter of a local class's constructor)
                let shadowed_free = match shape(f, call, &source.bytes) {
                    Some(Shape::Method { .. }) => None,
                    Some(Shape::Free { name, .. }) if f == Family::Cpp => Some(name),
                    _ => Some(String::new()),
                };
                if receiver_only && shadowed_free.as_deref().is_some_and(str::is_empty) {
                    continue;
                }
                // a free unqualified C++ call that a using-directive in force may also reach (a
                // namespace it nominates declares the name, or one unknown) is not decided here
                if f == Family::Cpp && !site["callee"].as_str().unwrap_or("").contains("::") {
                    if let Some(leaf) = shadowed_free.as_deref().filter(|n| !n.is_empty() && !n.contains("::")) {
                        let (units, _) = cpp_units.get_or_insert_with(|| cpp_units_of(graph));
                        if cpp_macro_replaces(&facts, units, &path, leaf, call) {
                            continue;
                        }
                        let visible = units.visible(&path).unwrap_or_else(|| units.closure(&path));
                        let index = cpp_directives.get_or_insert_with(|| crate::watcher::cpp_bindings::DirectiveIndex::new(graph));
                        let start = caller_scope(caller).unwrap_or_default();
                        if index.may_bring(&visible, &path, &start, leaf, (call.start_position().row + 1) as i64) {
                            continue;
                        }
                    }
                }
                let owner = owner_of(caller).or_else(|| function_owner(f, call, &source.bytes));
                let eval = Eval {
                    facts: &facts,
                    syntax: syntax(f),
                    ctx: Ctx { family: f, path: path.clone(), crate_root: caller.properties.get_string("rust_crate_root").unwrap_or("").to_owned() },
                    src: &source.bytes,
                    decl_files: &cache,
                    owner: function_owner(f, call, &source.bytes).filter(|_| matches!(f, Family::Cpp)).or(owner),
                    owner_scope: (f == Family::Cpp).then(|| caller_scope(caller)).flatten(),
                    scope: rust_scope(caller),
                    line: call.start_position().row + 1,
                byte: call.start_byte(),
                    active: std::cell::Cell::new(0),
                    memo: &memo,
                };
                if receiver_only && shadowed_free.as_deref().is_some_and(|n| !matches!(eval.find_decl(n, call), Lookup::Missing)) {
                    continue;
                }
                eval.warm(call);
                if f == Family::Cpp && !facts.cpp_specialized.is_empty() {
                    eval.cpp_note_aliases(call);
                }
                let decide_at = |eval: &Eval, call: Node| {
                  eval.memo.borrow_mut().alternatives = None;
                  let decided = match visible {
                    Some(target) => match shape(f, call, &source.bytes) {
                        // nothing of that name is bound where the call stands (`let x = x();`): the function is called
                        Some(Shape::Free { name, .. }) if matches!(eval.find_decl(&name, call), Lookup::Missing) => Some(Decision::Edge(target, "visible_function")),
                        Some(Shape::Free { .. }) => None,
                        // a method or path call in a macro argument is decided like any other (receiver type)
                        _ if site["reason"].as_str() == Some("macro_argument") => eval.decide(call, caller),
                        _ => None,
                    },
                    None if indirect_rs => None,
                    None => eval.decide(call, caller),
                  };
                  // a member lookup left ambiguous by build alternatives links them all
                  match decided {
                      None | Some(Decision::Typed(..)) if matches!(f, Family::Rust | Family::Cpp | Family::Go) => eval.noted_alternatives(call).or(decided),
                      other => other,
                  }
                };
                let decision = decide_at(&eval, call);
                // paths and file functions in macro arguments, which no Rust resolver saw
                let decision = match decision {
                    None if f == Family::Rust && site["reason"].as_str() == Some("macro_argument") => eval.rust_macro_path(call),
                    // a call `f(…)` the parser marked indirect (a value named `f` somewhere in the
                    // function) when no binding of `f` is in scope at the call
                    None if f == Family::Rust && site["reason"].as_str() == Some("indirect")
                        && matches!(shape(f, call, &source.bytes), Some(Shape::Free { .. })) => eval.rust_macro_path(call),
                    other => other,
                };
                // a free call naming a variant brought in by `use …::E::V`
                let decision = match decision {
                    None if f == Family::Rust && matches!(shape(f, call, &source.bytes), Some(Shape::Free { .. })) => eval.rust_imported_variant(call),
                    other => other,
                };
                // only a free call `f(…)` (no construction, no member access)
                let decision = if using_free && !matches!(shape(f, call, &source.bytes), Some(Shape::Free { .. })) { None } else { decision };
                let decision = match (&using_decl, decision) {
                    (None, d) => d,
                    (Some(qualified), Some(Decision::Edge(target, "construct")))
                        if constructed_class(graph, target).is_some_and(|q| q == *qualified) => Some(Decision::Edge(target, "construct")),
                    // `using ns::f;` then `f(…)`: the function `ns::f` the declaration names
                    (Some(qualified), _) => match shape(f, call, &source.bytes) {
                        Some(Shape::Free { name, arity }) => qualified.rsplit_once("::")
                            .and_then(|(space, _)| eval.cpp_free_function_in(Some(&format!("::{space}")), &name, arity, call))
                            .map(|m| Decision::Edge(m.id, "using_declaration")),
                        _ => None,
                    },
                };
                // a free call cannot reach a function of a header its translation unit does not include:
                // the function it names is another one, not found here
                let decision = match decision {
                    Some(Decision::Edge(target, _)) if f == Family::Cpp && shadowed_free.as_deref().is_some_and(|n| !n.is_empty())
                        && graph.get_node(target).ok().and_then(|n| n.properties.get_string("path").map(str::to_owned)).is_some_and(|there| {
                            there != path && !cpp_source_file(&there)
                                && cpp_units.get_or_insert_with(|| cpp_units_of(graph)).0.visible(&path).is_some_and(|seen| !seen.contains(&there))
                        }) => None,
                    other => other,
                };
                // identical twins on the line must agree
                let decision = if calls.len() > 1 {
                    // every twin decided by the same rule, the resolver's single candidate included
                    let at_twin = |twin: Node| {
                        let other = Eval {
                            owner: function_owner(f, twin, &source.bytes).filter(|_| matches!(f, Family::Cpp)).or(owner_of(caller).or_else(|| function_owner(f, twin, &source.bytes))),
                            line: twin.start_position().row + 1,
                            byte: twin.start_byte(),
                            active: std::cell::Cell::new(0),
                            ctx: Ctx { family: f, path: path.clone(), crate_root: eval.ctx.crate_root.clone() },
                            owner_scope: eval.owner_scope.clone(),
                            scope: eval.scope.clone(),
                            ..eval
                        };
                        decide_at(&other, twin)
                    };
                    if decision.is_some() && calls[1..].iter().all(|&twin| at_twin(twin) == decision) {
                        decision
                    } else {
                        // as many open sites as twins: each site is the twin in its place
                        let same: Vec<usize> = sites.iter().enumerate()
                            .filter(|(_, s)| s["line"] == site["line"] && s["callee"] == site["callee"]).map(|(i, _)| i).collect();
                        let mut twins = calls.clone();
                        twins.sort_by_key(|n| n.start_byte());
                        match same.iter().position(|i| *i == ordinal) {
                            Some(place) if f == Family::Rust && same.len() == twins.len() => at_twin(twins[place]),
                            _ => None,
                        }
                    }
                } else {
                    decision
                };
                // a Go call of a chain is at the line of its name
                let edge_props = |site: &Value, id: &str, flow: &str| match site["nameLine"].as_i64().filter(|_| f == Family::Go) {
                    Some(line) => edge_props(site, id, flow).with("call_site_line", line),
                    None => edge_props(site, id, flow),
                };
                match decision {
                    Some(Decision::Edge(target, flow)) if target != caller_id || flow != "construct" => {
                        let id = site_id(site, &path, caller_id, ordinal);
                        edges.push((caller_id, target, edge_props(site, &id, flow)));
                        resolved.insert(ordinal);
                    }
                    Some(Decision::Alternatives(targets, kind)) => {
                        let id = site_id(site, &path, caller_id, ordinal);
                        for target in &targets {
                            edges.push((caller_id, *target, alternative_props(edge_props(site, &id, kind), kind, targets.len())));
                        }
                        resolved.insert(ordinal);
                    }
                    Some(Decision::Typed(ty, via)) => {
                        sites_out[ordinal]["flowType"] = ty.into();
                        sites_out[ordinal]["flowVia"] = via.into();
                        changed = true;
                    }
                    _ => {}
                }
            }
            if !resolved.is_empty() || changed {
                updates.push((caller_id, sites_out, resolved));
            }
        }
    }
    // functions used as values in Python, TypeScript and JavaScript
    let script = |language: &str| is_script(language) && within(language);
    let script_references = scripts.function_values(script);
    let reviews = scripts.review(script, &script_references);
    drop(scripts);
    TYPES_OF.set(None);
    if let Some(world) = &world {
        for (f, path) in &static_files {
            if crate::index_operation::quiesce_pending() {
                break;
            }
            // the operator functions that expressions run (`a + b`, `a[i]`); the parsers record no site
            for (start, end, line, target, name) in if world.has_operators(*f) { world.operators(path) } else { Vec::new() } {
                let Some(caller) = world.caller(path, start, end).filter(|c| *c != target) else { continue };
                let site = serde_json::json!({"operator": true, "callee": name, "line": line, "startByte": start, "endByte": end, "kind": "operator"});
                edges.push((caller, target, edge_props(&site, &format!("{path}:{caller}:{line}:{name}:{start}"), "operator")));
            }
            // a function used as a value is a reference, never a call
            for r in world.references(path) {
                let Some(from) = world.caller(path, r.start, r.end) else { continue };
                references.push((from, r.target, PropertyMap::new()
                    .with("reference_kind", "function_value")
                    .with("resolver", RESOLVER)
                    .with("resolved_by", "cross_file_resolution")
                    .with("resolution_status", "resolved_static")
                    .with("binding", r.written)
                    .with("line", r.line as i64)
                    .with("column", r.column as i64)));
            }
        }
    }
    drop(world);
    for (from, to, props) in references {
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
    lang::resolve(graph, &within, &mut edges, &mut updates);
    statics::reopen(graph, reopened);
    let count = edges.len();
    for (from, to, props) in edges {
        let _ = graph.add_edge(from, to, EdgeType::Calls, props);
    }
    for (id, sites, resolved) in updates {
        let Ok(node) = graph.get_node(id) else { continue };
        let remaining: Vec<Value> = sites.into_iter().enumerate().filter(|(i, _)| !resolved.contains(i)).map(|(_, s)| s).collect();
        let mut names: Vec<String> = Vec::new();
        for s in &remaining {
            if let Some(c) = s["callee"].as_str() {
                if !names.iter().any(|n| n == c) {
                    names.push(c.to_owned());
                }
            }
        }
        // names the language resolvers kept without a site stay listed
        for name in node.properties.get_string_list_compat("unresolved_calls").unwrap_or_default() {
            let had_site = node.properties.get_string("unresolved_call_sites").is_some_and(|raw| raw.contains(&format!("\"callee\":{}", serde_json::to_string(&name).unwrap_or_default())));
            if !had_site && !names.contains(&name) {
                names.push(name);
            }
        }
        let props = node.properties.clone()
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap_or_default())
            .with("unresolved_count", names.len().max(remaining.len()) as i64)
            .with("unresolved_calls", names);
        let _ = graph.update_node_properties(id, props);
    }
    // functions used as values
    values::resolve(graph, &facts, &within);
    // after it: that pass removes the earlier edges of every language
    crate::watcher::script_flow::relink(graph, script_references, script);
    crate::watcher::script_flow::apply_reviews(graph, reviews, |site, flow| edge_props(site, site["callSiteId"].as_str().unwrap_or(""), flow));
    if count > 0 {
        tracing::info!("[type_flow] {} call edges from the common type-flow pass", count);
    }
    count
}

#[path = "type_flow_values.rs"]
mod values;

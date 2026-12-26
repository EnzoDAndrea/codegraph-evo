// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Rank hypotheses, never create Calls edges.
use crate::domain::node_props::{language, name, path, visibility};
use codegraph::Node;
use serde_json::Value;

pub(crate) fn qualified(n: &Node) -> &str {
    n.properties.get_string("qualified_name").filter(|s| !s.is_empty()).unwrap_or_else(|| name(n))
}

fn parts(text: &str) -> impl DoubleEndedIterator<Item = &str> {
    text.rsplit([':', '.', '/', '#', '\\']).filter(|p| !p.is_empty())
}

pub(crate) fn external(site: &Value) -> bool {
    matches!(site["receiverClass"].as_str(), Some("external_binding" | "builtin"))
}

// A call site is not identified by a line number. Keep
// evidence from the parser separate from the query's ranking explanation.
pub(crate) fn evidence(entry: &mut Value, site: &Value) {
    for key in ["callSiteId", "column", "endLine", "endColumn", "startByte", "endByte",
                "memberReason", "receiverCv", "receiverHint", "flowType"] {
        if let Some(v) = site.get(key).filter(|v| v.is_string() || v.is_number()) {
            entry[key] = v.clone();
        }
    }
    if let Some(reason) = site["reason"].as_str() {
        entry["siteReason"] = reason.into();
    }
}

pub(crate) fn site_order(a: &Value, b: &Value) -> std::cmp::Ordering {
    a["column"].as_u64().cmp(&b["column"].as_u64())
        .then_with(|| a["callSiteId"].as_str().cmp(&b["callSiteId"].as_str()))
        .then_with(|| a["callee"].as_str().cmp(&b["callee"].as_str()))
}

pub(crate) fn external_for(site: &Value, caller: &Node, target: &Node) -> bool {
    external(site) || (standard_member(site, language(caller)) && !qualified(target).starts_with("std::"))
}

pub(crate) fn receiver_class<'a>(site: &'a Value, entry: &Value) -> Option<&'a str> {
    site["receiverClass"].as_str().or_else(|| {
        (entry["resolutionStatus"] == "external").then_some("standard_library")
    })
}


pub(crate) fn outgoing(site: &Value, lang: &str) -> &'static str {
    let callee = site["callee"].as_str().unwrap_or("");
    if external(site) || standard_member(site, lang) || (lang == "cpp" && callee.starts_with("std::")
        && !callee.contains(['.', '(']) && !callee.contains("->")) {
        "external"
    } else {
        "unresolved"
    }
}

fn mentions(text: &str, owner: &str) -> bool {
    !owner.is_empty() && text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|t| t == owner)
}

/// Lower is stronger. Type disagreements are not exclusions: aliases, overloads,
/// inheritance and implicit conversions may all be invisible to this parser.
pub(crate) fn rank(caller: &Node, target: &Node, site: &Value, returns: &Returns) -> (u8, &'static str) {
    rank_with(caller, target, site, returns, &std::cell::OnceCell::new())
}

/// Whether the arguments of a site fit a target, computed at most once per pair.
type Fit = std::cell::OnceCell<Result<bool, &'static str>>;

fn rank_with(caller: &Node, target: &Node, site: &Value, returns: &Returns, fit: &Fit) -> (u8, &'static str) {
    if external(site) { return (9, "external"); }
    if external_for(site, caller, target) {
        return (9, "standard_library");
    }
    let lang = language(target);
    let from = language(caller);
    if !lang.is_empty() && !from.is_empty() && lang != from
        && !matches!((lang, from), ("c", "cpp") | ("cpp", "c") | ("javascript","typescript") | ("typescript","javascript")) {
        return (8, "other_language");
    }
    let callee = site["callee"].as_str().unwrap_or("");
    let q = qualified(target);
    let owner = scope(target).unwrap_or("");
    let local = !path(target).is_empty() && path(caller) == path(target);
    let exact = match *fit.get_or_init(|| overload(target, site, returns)) {
        Ok(exact) => exact,
        Err(reason) => return (7, reason),
    };
    if let Some((score, reason)) = typed_rank(caller, target, site, returns) {
        if score <= 2 && exact { return (0, "receiver_and_arguments"); }
        return (score, reason);
    }
    if !owner.is_empty() && q == callee { return (0, "qualified_name"); }
    if !owner.is_empty() && scope(caller) == Some(owner)
        && (!callee.contains(['.', '>']) || callee.starts_with("this") || callee.starts_with("self.")) {
        return (2, "owner_scope");
    }
    if local { return (3, "same_file"); }
    // the caller's file imports or includes the target's module
    if returns.imports(caller, target) { return (3, "imported_module"); }
    if !owner.is_empty() && ["test_terms", "body_prefix", "signature"].iter()
        .filter_map(|key| caller.properties.get_string(key)).any(|text| mentions(text, owner)) {
        return (4, "owner_mentioned");
    }
    if !owner.is_empty() && visibility(target) == "private" {
        return (6, "unconfirmed_receiver");
    }
    (5, "simple_name")
}

/// the refuting reasons whose hypotheses were true in at most 1 % of the
/// measured cases, by caller language (measure: Rust/TS/Python receiver conflicts 0.26 %, other languages 0 %;
/// C++ receiver and arity conflicts 21–24 %, so they stay `ambiguous`).
pub(crate) fn conflicting(reason: &str, caller_language: &str) -> bool {
    match reason {
        "other_language" => true,
        "receiver_conflict" => matches!(caller_language, "rust" | "typescript" | "javascript" | "python"),
        _ => false,
    }
}

pub(crate) fn annotate(entry: &mut Value, caller: &Node, target: &Node, site: &Value, returns: &Returns) {
    evidence(entry, site);
    let fit = Fit::new();
    let (priority, reason) = rank_with(caller, target, site, returns, &fit);
    let status = match priority {
        0..=2 => "probable",
        9 => "external",
        _ if conflicting(reason, language(caller)) => "conflicting",
        _ => "ambiguous",
    };
    entry["resolutionStatus"] = status.into();
    entry["candidateEvidence"] = reason.into();
    entry["candidateRank"] = priority.into();
    entry["candidateOrder"] = order_with(caller, target, site, returns, &fit).into();
}

/// the order among hypotheses of the same rank (lower first): a receiver named after the target's
/// owner, then a compatible arity, then the caller's closeness to the target (same file, same folder or importing
/// file, common folder, elsewhere). Ordering only: no status changes, no edges.
fn order_with(caller: &Node, target: &Node, site: &Value, returns: &Returns, fit: &Fit) -> u64 {
    let callee = site["callee"].as_str().unwrap_or("");
    let owner = scope(target).unwrap_or("").rsplit([':', '.']).next().unwrap_or("").to_lowercase();
    let receiver = callee.rsplit_once(['.', '>', ':']).map(|(r, _)| r).unwrap_or("");
    let receiver = receiver.rsplit(|c: char| !c.is_alphanumeric() && c != '_').find(|t| !t.is_empty()).unwrap_or("")
        .trim_matches('_').to_lowercase();
    let named = !owner.is_empty() && !receiver.is_empty() && (owner.contains(&receiver) || receiver.contains(&owner)
        || (receiver.len() >= 3 && owner.starts_with(&receiver[..3])));
    let arity = match *fit.get_or_init(|| overload(target, site, returns)) { Ok(true) => 0, Ok(false) => 1, Err(_) => 2 };
    let (from, to) = (path(caller), path(target));
    let dir = |p: &str| p.rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default();
    let closeness = if !to.is_empty() && from == to {
        0
    } else if dir(from) == dir(to) || returns.imports(caller, target) {
        1
    } else {
        let common = from.split('/').zip(to.split('/')).take_while(|(a, b)| a == b).count();
        if common >= from.split('/').count().saturating_sub(2) { 2 } else { 3 }
    };
    (u64::from(!named)) * 16 + arity * 4 + closeness
}

/// the whole candidate set summarised by (status, evidence, proven receiver type),
/// largest groups first, at most 20 (the rest counted in `other`), each with 3 examples and its most frequent files.
pub(crate) fn groups(candidates: &[Value]) -> Value {
    use std::collections::BTreeMap;
    type Group = (usize, Vec<Value>, BTreeMap<String, usize>);
    let mut by_key: BTreeMap<(String, String, String), Group> = BTreeMap::new();
    for c in candidates {
        let key = (
            c["resolutionStatus"].as_str().unwrap_or("ambiguous").to_owned(),
            c["candidateEvidence"].as_str().unwrap_or("unknown").to_owned(),
            c["flowType"].as_str().unwrap_or("unknown").to_owned(),
        );
        let group = by_key.entry(key).or_insert_with(|| (0, Vec::new(), BTreeMap::new()));
        group.0 += 1;
        if group.1.len() < 3 {
            group.1.push(serde_json::json!({"path": c["path"], "line": c["line"], "callSiteId": c["callSiteId"]}));
        }
        *group.2.entry(c["path"].as_str().unwrap_or("").to_owned()).or_insert(0) += 1;
    }
    let mut list: Vec<((String, String, String), Group)> = by_key.into_iter().collect();
    list.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then_with(|| a.0.cmp(&b.0)));
    let other: usize = list.iter().skip(20).map(|(_, g)| g.0).sum();
    let groups: Vec<Value> = list.into_iter().take(20).map(|((status, evidence, receiver), (count, examples, files))| {
        let mut files: Vec<(String, usize)> = files.into_iter().collect();
        files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        serde_json::json!({
            "resolutionStatus": status, "candidateEvidence": evidence, "receiverType": receiver, "count": count,
            "examples": examples, "files": files.into_iter().take(3).map(|(path, n)| serde_json::json!({"path": path, "count": n})).collect::<Vec<_>>(),
        })
    }).collect();
    serde_json::json!({"groups": groups, "other": other})
}

pub(crate) fn priority(entry: &Value) -> u64 {
    entry["candidateRank"].as_u64().unwrap_or(5)
}

// A conflict lowers a hypothesis, never removes a call site.
use std::collections::HashMap;
use codegraph::{CodeGraph, NodeType};
use crate::watcher::cpp_bindings::{arity, comparable, parameter_types};

#[derive(Default)]
pub(crate) struct Returns {
    functions: HashMap<String, HashMap<String, Option<String>>>,
    bases: Hierarchy,
    fields: HashMap<String, HashMap<String, Option<String>>>,
    /// (importing file, imported file) pairs from `Imports` edges.
    imported: std::collections::HashSet<(String, String)>,
    /// C++ functions by owner, name and parameter types -> the most defaults any declaration writes.
    defaults: HashMap<(String, String, Vec<String>), usize>,
    /// the simple names of the repository types.
    types: std::collections::HashSet<String>,
}

/// what the declarations and the definition of one C++ function share.
fn cpp_identity(node: &Node) -> Option<(String, String, Vec<String>)> {
    let params = parameter_types(&node.properties)?;
    Some((scope(node).unwrap_or("").to_owned(), parts(name(node)).next()?.to_owned(), params))
}

/// Handles a member call sees through: the receiver is the first type argument.
const HANDLES: &[&str] = &["unique_ptr", "shared_ptr", "weak_ptr", "optional", "expected", "reference_wrapper", "QPointer",
    "QSharedPointer", "QScopedPointer", "QWeakPointer", "Box", "Arc", "Rc", "Option", "Optional"];

/// the type a member call on a value of the written type looks at (`QPointer<T>` → `T`).
fn pointed(written: &str) -> &str {
    let mut t = written.trim();
    loop {
        let inner = t.trim_start_matches(['*', '&']).trim_start();
        let inner = inner.strip_prefix("const ").or_else(|| inner.strip_prefix("mut ")).unwrap_or(inner);
        let Some((base, rest)) = inner.split_once('<') else { return t };
        if !parts(base.trim()).next().is_some_and(|b| HANDLES.contains(&b)) { return t; }
        let mut depth = 0usize;
        let end = rest.char_indices().find(|(_, c)| {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ',' if depth == 0 => return true,
                '>' | ')' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            false
        }).map(|(i, _)| i);
        let Some(end) = end else { return t };
        t = rest[..end].trim();
    }
}

fn factory(site: &Value) -> Option<&str> {
    let written = site["receiverType"].as_str().unwrap_or("");
    let f = if let Some(call) = written.strip_prefix("call|") {
        call.rsplit_once('|')?.0
    } else {
        if !matches!(written, "" | "?") { return None; }
        let callee = site["callee"].as_str()?;
        let (receiver, _) = callee.rsplit_once("->").or_else(|| callee.rsplit_once('.'))?;
        receiver.strip_suffix("()")?
    };
    identifier(f).then_some(f)
}

fn identifier(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn type_name(s: &str) -> Option<&str> {
    let s = s.trim().trim_start_matches(['*', '&']).trim_start();
    let s = s.strip_prefix("const ").or_else(|| s.strip_prefix("mut ")).unwrap_or(s);
    let s = s.trim_end_matches(['*', '&', '?', ' ']).split('<').next()?.trim();
    if s.is_empty() || matches!(s, "void" | "auto" | "any" | "unknown" | "Self" | "var")
        || !s.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '.')) {
        return None;
    }
    Some(s)
}

impl Returns {

    /// The names of the functions a site uses as a receiver: only their return types are kept.
    pub(crate) fn factories(site: &Value, needed: &mut std::collections::HashSet<String>) {
        if let Some(f) = factory(site) { needed.insert(f.to_owned()); }
        if let Some(expr) = site["callee"].as_str().and_then(|s| s.rsplit_once('.')).map(|v| v.0) {
            if expr.contains("().") {
                needed.extend(expr.split('.').take(5).filter_map(|s| s.strip_suffix("()")).filter(|f| identifier(f)).map(str::to_owned));
            }
        }
    }

    pub(crate) fn named(graph: &CodeGraph, needed: &std::collections::HashSet<String>) -> Self {
        let mut index = Self::default();
        for (_, edge) in graph.iter_edges() {
            if edge.edge_type == codegraph::EdgeType::Imports {
                if let (Ok(a), Ok(b)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) {
                    let (from, to) = (path(a), path(b));
                    if !from.is_empty() && !to.is_empty() && from != to {
                        index.imported.insert((from.to_owned(), to.to_owned()));
                    }
                }
                continue;
            }
            if !matches!(edge.edge_type, codegraph::EdgeType::Extends | codegraph::EdgeType::Implements) { continue; }
            let (Ok(a), Ok(b)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
            let class_lang = |node: &Node| {
                let lang = language(node);
                if lang.is_empty() && node.properties.get_string("cpp_member_lookup").is_some() {
                    "cpp".to_owned()
                } else { lang.to_owned() }
            };
            let lang = class_lang(a);
            if lang.is_empty() || lang != class_lang(b)
                || !matches!(a.node_type, NodeType::Class | NodeType::Interface | NodeType::Type)
                || !matches!(b.node_type, NodeType::Class | NodeType::Interface | NodeType::Type) { continue; }
            if let (Some(child), Some(base)) = (parts(name(a)).next(), parts(name(b)).next()) {
                index.bases.entry(lang).or_default().entry(child.to_owned()).or_default().push(base.to_owned());
            }
        }
        for (_, node) in graph.iter_nodes() {
            // The C++ mapper can omit language on class nodes. The field
            // metadata is parser-specific; consult it only from a C++ site.
            if node.node_type == NodeType::Class {
                if let Some(fields) = node.properties.get_string_list_compat("cpp_field_types") {
                    for field in fields {
                        let mut columns = field.split('|');
                        let (Some(key), Some("ptr" | "val"), Some(written)) =
                            (columns.next(), columns.next(), columns.next()) else { continue };
                        let Some(owner) = parts(qualified(node)).next() else { continue };
                        let value = type_name(pointed(written)).map(str::to_owned);
                        index.fields.entry(owner.to_owned()).or_default().entry(key.to_owned())
                            .and_modify(|previous| if *previous != value { *previous = None; })
                            .or_insert(value);
                    }
                }
            }
            if matches!(node.node_type, NodeType::Class | NodeType::Interface | NodeType::Type) {
                if let Some(simple) = parts(name(node).split('<').next().unwrap_or("")).next() {
                    index.types.insert(simple.to_owned());
                }
            }
            let written = node.properties.get_int("cpp_default_arguments").and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
            if written > 0 && node.node_type == NodeType::Function {
                if let Some(key) = cpp_identity(node) {
                    let most = index.defaults.entry(key).or_insert(0);
                    *most = written.max(*most);
                }
            }
            if needed.is_empty() { continue; }
            if node.node_type != NodeType::Function || language(node).is_empty() { continue; }
            let Some(f) = parts(name(node)).next().filter(|f| needed.contains(*f)) else { continue };
            let ty = node.properties.get_string("return_type").and_then(type_name).map(str::to_owned);
            let entries = index.functions.entry(language(node).to_owned()).or_default();
            if let Some(owner) = scope(node) {
                entries.entry(format!("{owner}#{f}"))
                    .and_modify(|existing| if *existing != ty { *existing = None; })
                    .or_insert_with(|| ty.clone());
            }
            entries.entry(f.to_owned())
                .and_modify(|existing| if *existing != ty { *existing = None; })
                .or_insert(ty);
        }
        index
    }

    fn imports(&self, caller: &Node, target: &Node) -> bool {
        !self.imported.is_empty() && self.imported.contains(&(path(caller).to_owned(), path(target).to_owned()))
    }

    fn infer(&self, caller: &Node, site: &Value) -> Option<&str> {
        self.functions.get(language(caller))?.get(factory(site)?)?.as_deref()
    }
}

fn overload(target: &Node, site: &Value, returns: &Returns) -> Result<bool, &'static str> {
    if language(target) == "java" { return java_overload(target, site); }
    let props = &target.properties;
    let Some((total, required, variadic)) = arity(props) else { return Ok(false) };
    let args = site["argumentTypes"].as_array();
    let Some(n) = site["arguments"].as_u64().map(|n| n as usize).or_else(|| args.map(Vec::len))
        else { return Ok(false) };
    let required = if n < required && !returns.defaults.is_empty() {
        // the defaults of an out-of-line definition are written in its declaration
        let declared = cpp_identity(target).and_then(|key| returns.defaults.get(&key).copied()).unwrap_or(0);
        required.min(total.saturating_sub(declared))
    } else { required };
    if n < required || (!variadic && n > total) { return Err("arity_conflict"); }
    let Some(args) = args.filter(|a| a.len() == n && n > 0) else { return Ok(false) };
    let Some(params) = parameter_types(props) else { return Ok(false) };
    if n > params.len() { return Ok(false); }
    // A non-exact type may still permit an implicit conversion.
    Ok(args.iter().zip(params).all(|(arg, param)| arg.as_str().is_some_and(|t|
        !matches!(t, "" | "?" | "this*") && !t.starts_with("field:") && comparable(t) == param)))
}

fn typed_rank(caller: &Node, target: &Node, site: &Value, returns: &Returns) -> Option<(u8, &'static str)> {
    let callee = site["callee"].as_str()?;
    let owner = scope(target)?;
    let own = scope(caller);
    let lang = language(target);
    let cpp = lang == "cpp";
    let qualifier = callee.rsplit_once("::").map(|(prefix, _)| prefix);
    let receiver = callee.rsplit_once("->").or_else(|| callee.rsplit_once('.')).map(|(prefix, _)| prefix);
    let as_const = cpp && receiver == Some("std::as_const(*this)");
    if site["receiverFields"].as_array().is_some_and(|fields| !fields.is_empty()) { return None; }
    let raw = site["receiverType"].as_str().or_else(|| site["receiverType"]["text"].as_str()).unwrap_or("");
    let explicit = raw.strip_prefix("val|").or_else(|| raw.strip_prefix("ptr|")).unwrap_or(raw);
    let (ty, reason) = if as_const {
        (own?, "const_receiver")
    } else if let Some(t) = type_name(pointed(explicit)) {
        (t, "receiver_type")
    } else if let Some(t) = site["receiverHint"].as_str()
        .and_then(|hint| hint.strip_prefix("val|").or_else(|| hint.strip_prefix("ptr|"))).map(pointed).and_then(type_name) {
        (t, "lexical_receiver")
    } else if let Some(t) = site["rustReceiver"]["source"]["type"].as_str()
        .filter(|_| lang == "rust" && site["rustReceiver"]["source"]["kind"] == "written"
            && site["rustReceiver"]["steps"].as_array().is_some_and(Vec::is_empty)).and_then(type_name) {
        (t, "written_receiver")
    } else if matches!(receiver, Some("this" | "self" | "(*this)")) {
        (own?, "instance_receiver")
    } else if let Some(t) = site["flowType"].as_str().filter(|t| identifier(t)) {
        // the receiver type the common type-flow pass proved
        (t, "flow_type")
    } else if let Some(t) = returns.infer(caller, site) {
        (t, "return_type")
    } else if let Some(t) = receiver.and_then(|r| returns.chain(caller, r)) {
        (t, "return_chain")
    } else if let Some(t) = receiver.and_then(|r| local_type(caller, r, callee)) {
        (t, "local_constructor")
    } else if cpp && raw.is_empty() && receiver.is_some() {
        let field = receiver?.strip_prefix("this->").unwrap_or(receiver?);
        if !identifier(field) { return None; }
        let t = returns.fields.get(own?)?.get(field)?.as_deref()?;
        (t, "member_field")
    } else if let Some(t) = qualifier.filter(|_| receiver.is_none()).and_then(type_name) {
        (t, "qualified_owner")
    } else { return None };
    let expanded = alias(caller, ty, callee);
    let actual = parts(expanded.unwrap_or(ty)).next()?;
    // an extension (`fun Node.ext()`, `static int Ext(this Node n)`) is called on the type it extends, never
    // on the class or the package that declares it
    let extended = ["kotlin_receiver", "csharp_extension_type"].iter().find_map(|key| target.properties.get_string(key));
    if let Some(extended) = extended.filter(|_| actual != owner) {
        let of = type_name(extended).and_then(|t| parts(t).next())?;
        if of == actual { return Some((1, "extension_receiver")); }
        if returns.related(lang, actual, of) { return Some((2, "extension_receiver")); }
        // a type parameter or a type outside the repository proves nothing
        return returns.types.contains(of).then_some((7, "receiver_conflict"));
    }
    if actual != owner {
        if returns.related(lang, actual, owner) { return Some((2, "inherited_receiver")); }
        if returns.related(lang, owner, actual) { return Some((4, "possible_override")); }
        // the owner of a free function is a namespace, which an alias may name (`ex::project`)
        if reason == "qualified_owner" && !returns.types.contains(actual) && !returns.types.contains(owner)
            && ["parent_class", "owner"].iter().all(|key| target.properties.get_string(key).is_none_or(str::is_empty)) { return None; }
        return Some((7, "receiver_conflict"));
    }
    if reason == "lexical_receiver" { return Some((3, reason)); }
    if cpp && !as_const && matches!(reason, "local_constructor" | "receiver_type" | "member_field") {
        // A class match alone does not establish which cv overload was called.
        let sig = target.properties.get_string("cpp_parameter_signature").unwrap_or("");
        let const_target = sig.rsplit_once(')').is_some_and(|(_, tail)| tail.contains("const"));
        let const_caller = caller.properties.get_string("cpp_parameter_signature")
            .and_then(|s| s.rsplit_once(')')).is_some_and(|(_, tail)| tail.contains("const"));
        if site["receiverCv"] == "const" && !sig.is_empty() {
            return if const_target { Some((1, "const_receiver")) } else { Some((7, "const_conflict")) };
        }
        if site["receiverCv"] == "volatile" { return Some((4, "cv_unconfirmed")); }
        if const_target && (reason == "local_constructor" || (reason == "receiver_type" && raw.starts_with("val|"))) { return Some((3, "cv_unconfirmed")); }
        if reason == "member_field" && const_caller && !const_target && !sig.is_empty() {
            return Some((4, "cv_unconfirmed"));
        }
    }
    if expanded.is_some() { return Some((2, "local_alias")); }
    if as_const {
        let sig = target.properties.get_string("cpp_parameter_signature")?;
        let suffix = sig.rsplit_once(')')?.1;
        if !suffix.split(|c: char| !c.is_alphanumeric()).any(|w| w == "const") {
            return Some((7, "const_conflict"));
        }
    }
    Some((1, reason))
}


fn scope(node: &Node) -> Option<&str> {
    ["parent_class", "owner"].iter()
        .filter_map(|key| node.properties.get_string(key))
        .find_map(|s| type_name(s).and_then(|s| parts(s).next()))
        .or_else(|| parts(qualified(node)).nth(1))
}

fn java_overload(target: &Node, site: &Value) -> Result<bool, &'static str> {
    let Some(params) = target.properties.get_string_list("java_parameter_types") else { return Ok(false) };
    let receiver = &site["receiverType"];
    let Some(n) = receiver["arity"].as_u64().map(|n| n as usize) else { return Ok(false) };
    let variadic = target.properties.get_bool("java_varargs") == Some(true);
    if variadic {
        return if n < params.len().saturating_sub(1) { Err("arity_conflict") } else { Ok(false) };
    }
    if n != params.len() { return Err("arity_conflict"); }
    let Some(args) = receiver["args"].as_array().filter(|a| a.len() == n && n > 0) else { return Ok(false) };
    Ok(args.iter().zip(params).all(|(arg, param)| {
        arg["prim"].as_str().or_else(|| arg["jdk"].as_str()).or_else(|| arg["type"]["text"].as_str())
            .is_some_and(|t| !t.is_empty() && t == param)
    }))
}



// Hypotheses from a bounded source prefix. Never use these to emit Calls.
// Require the binding to precede a visible use; ignore complex expressions.
fn local_type<'a>(caller: &'a Node, variable: &str, callee: &str) -> Option<&'a str> {
    if !identifier(variable) { return None; }
    let before = local_prefix(caller, callee)?;
    let mut found = None;
    for statement in before.split([';', '\n', '{', '}']) {
        let line = statement.trim();
        if line.contains(['"', '\'', '#']) || line.contains("//") || line.contains("/*") { continue; }
        let Some((lhs, rhs)) = line.split_once('=') else { continue };
        let mut words = lhs.split_whitespace().rev();
        if words.next()?.trim_start_matches(['&','*']) != variable { continue; }
        if found.is_some() { return None; }
        let keyword = words.next()?;
        if !matches!(keyword, "auto" | "var" | "let" | "const" | "mut") { return None; }
        let rhs = rhs.trim().strip_prefix("new ").unwrap_or(rhs.trim());
        let ctor = rhs.split_once('(')?.0.trim();
        let ctor = ctor.strip_suffix("::new").unwrap_or(ctor);
        let ty = type_name(ctor)?;
        if !parts(ty).next()?.starts_with(char::is_uppercase) { return None; }
        found = Some(ty);
    }
    found
}

fn alias<'a>(caller: &'a Node, ty: &str, callee: &str) -> Option<&'a str> {
    if !identifier(ty) { return None; }
    let before = local_prefix(caller, callee)?;
    let mut matches = before.split([';', '\n','{','}']).filter_map(|line| {
        let (lhs, rhs) = line.trim().split_once('=')?;
        let mut words = lhs.split_whitespace();
        if !matches!(words.next()?, "using" | "type") || words.next()? != ty || words.next().is_some() { return None; }
        type_name(rhs)
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

type Hierarchy = HashMap<String, HashMap<String, Vec<String>>>;

impl Returns {
    fn related(&self, lang: &str, derived: &str, base: &str) -> bool {
        let Some(edges) = self.bases.get(lang) else { return false };
        let mut frontier = vec![derived];
        let mut visited = std::collections::HashSet::new();
        while let Some(current) = frontier.pop() {
            if visited.len() >= 32 { break; }
            if !visited.insert(current) { continue; }
            if let Some(bases) = edges.get(current) {
                if bases.iter().any(|b| b == base) { return true; }
                frontier.extend(bases.iter().take(32).map(String::as_str));
            }
        }
        false
    }

    fn chain(&self, caller: &Node, receiver: &str) -> Option<&str> {
        let mut calls = receiver.split('.');
        let first = calls.next()?.strip_suffix("()")?;
        let types = self.functions.get(language(caller))?;
        let mut ty = types.get(first)?.as_deref()?;
        let mut depth = 0;
        for call in calls {
            depth += 1;
            if depth > 4 { return None; }
            let method = call.strip_suffix("()")?;
            if !identifier(method) { return None; }
            ty = types.get(&format!("{}#{method}", parts(ty).next()?))?.as_deref()?;
        }
        (depth > 0).then_some(ty)
    }
}


pub(crate) fn standard_member(site: &Value, lang: &str) -> bool {
    if lang != "cpp" { return false; }
    let raw = site["receiverType"].as_str().unwrap_or("");
    let Some(ty) = raw.strip_prefix("val|").or_else(|| raw.strip_prefix("ptr|")) else { return false };
    let Some(class) = ty.strip_prefix("std::") else { return false; };
    let Some((receiver, method)) = site["callee"].as_str().and_then(|s| s.rsplit_once("->").or_else(|| s.rsplit_once('.'))) else { return false };
    if !identifier(receiver) { return false; }
    matches!(class.split('<').next(), Some("string" | "string_view" | "basic_string" | "basic_string_view" |
        "map" | "set" | "multimap" | "multiset" | "unordered_map" | "unordered_set"))
        && matches!(method, "find" | "begin" | "end" | "size" | "empty")
        && !class.contains(">::")
}




// The text fallback accepts only one unambiguous binding in the visible
// block. Parser facts take precedence. Ignore truncated/quoted syntax.
fn local_prefix<'a>(caller: &'a Node, callee: &str) -> Option<&'a str> {
    let body = caller.properties.get_string("body_prefix")?;
    let (before, after) = body.split_once(callee)?;
    if before.len() > 4096 || after.contains(callee) || before.ends_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    if before.contains(['"', '\'', '#', '\x60']) || before.contains("//") || before.contains("/*") {
        return None;
    }
    Some(before.rsplit(['{','}']).next()?)
}

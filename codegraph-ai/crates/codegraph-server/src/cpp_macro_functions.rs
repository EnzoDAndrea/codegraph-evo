// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the functions, classes and members that the
//! macros of the repository write where they are used. The parser records the uses of a file (`cpp_macro_uses`) and the text of the macros
//! (`cpp_macro_body`); here, where the macros of the included files are known, a use is expanded, its text is read by the C++ parser in the
//! scope of the use, and what it declares goes into the graph at the line of the use. Every run decides again: what an earlier run
//! added stays when nothing changed, and goes away with the macro.
use super::{unit_file, TranslationUnits};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap, PropertyValue};
use codegraph_cpp::macro_expansion::{declares, expand, written, Definition, MacroUse, Meaning};
use codegraph_parser_api::CodeParser;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// On what a use wrote: the use and its text (`start:hash`).
const USE: &str = "cpp_macro_use";
/// The code of the function is in the macro: its calls are nowhere in the file.
pub(crate) const OF_MACRO: &str = "cpp_macro_text";
/// The node the parser made of `HANDLER(open) { … }`, which the function written by the macro takes the place of.
const REPLACED: &str = "cpp_macro_replaced";
/// On a class or a file: the lists before the names written by macros were added to them.
const BEFORE: &str = "cpp_macro_lists_before";
/// on a file: the variables its macros declare in function bodies (`[name, first line, last line, expression]`).
pub(super) const LOCALS: &str = "cpp_macro_locals";
/// The macros of a class body whose every use was expanded.
pub(super) const WRITTEN: &str = "cpp_macros_written";
/// On a function read again without the use before it: where the declaration the parser had made of both starts.
const JOINED: &str = "cpp_macro_joined";
const CLASS_LISTS: [&str; 5] = ["cpp_member_names", "cpp_field_types", "cpp_field_cv", "cpp_member_usings", "cpp_using_paths"];
const FILE_LISTS: [&str; 4] = ["cpp_namespace_names", "cpp_using_directives", "cpp_using_declarations", "cpp_namespace_aliases"];

struct Macro {
    path: String,
    line: i64,
    parameters: Option<Vec<String>>,
    body: Option<String>,
    /// whether the plain build has it: None when it is not known
    held: Option<bool>,
    conditions: String,
}

/// What one use writes, read as a source of its own.
struct Made {
    path: String,
    key: String,
    nodes: Vec<(NodeId, NodeType, PropertyMap)>,
    edges: Vec<(NodeId, NodeId, EdgeType, PropertyMap)>,
    /// the nodes of the class around the use, or of the file
    of_scope: HashSet<NodeId>,
    class: Option<usize>,
    lists: Vec<(&'static str, Vec<String>)>,
    /// of `HANDLER(open) { … }`: the start of the use, and what a byte of the body is moved by
    body: Option<(i64, i64)>,
    name: String,
}

/// A macro that can write a declaration: `f(…) {…}`, `f(…);`, uses of other macros.
fn may_write(m: &Macro) -> bool {
    m.body.as_deref().is_some_and(|b| match m.parameters {
        Some(_) => b.contains('(') || b.contains('=') || b.contains("struct ") || b.contains("class ") || b.contains("using "),
        None => b.contains(['{', ';', '=']) || b.contains('(') && b.starts_with(|c: char| c.is_ascii_uppercase()),
    })
}

/// What `name` stands for at the line `line` of `path`.
fn meaning(macros: &HashMap<String, Vec<Macro>>, visible: &HashSet<String>, path: &str, line: i64, name: &str) -> Meaning {
    let Some(all) = macros.get(name) else { return Meaning::Name };
    let there: Vec<&Macro> = all.iter().filter(|m| m.held != Some(false)).collect();
    let mut own: Vec<&&Macro> = there.iter().filter(|m| m.path == path && m.line < line).collect();
    own.sort_by_key(|m| m.line);
    let chosen: Vec<&Macro> = match own.last() {
        // the last one before the use, with the other branches of its `#if`
        Some(last) => own.iter().filter(|m| m.line == last.line || !last.conditions.is_empty() && last.held.is_none() && exclusive(&m.conditions, &last.conditions)).map(|m| **m).collect(),
        None => there.into_iter().filter(|m| m.path != path && visible.contains(&m.path)).collect(),
    };
    let Some(first) = chosen.first() else { return Meaning::Name };
    if chosen.iter().any(|m| m.parameters != first.parameters || m.body != first.body) {
        return Meaning::Unknown;
    }
    match &first.body {
        Some(body) => Meaning::Macro(Definition { parameters: first.parameters.clone(), body: body.clone() }),
        // (a number, a text: what it is changes nothing)
        None => Meaning::Name,
    }
}

/// Two branches of one `#if`: a condition that one takes and the other does not.
fn exclusive(a: &str, b: &str) -> bool {
    let keys = |t: &str| -> Vec<(String, bool)> { serde_json::from_str::<Vec<Vec<(String, bool)>>>(t).unwrap_or_default().into_iter().flatten().collect() };
    let b = keys(b);
    keys(a).iter().any(|(text, taken)| b.iter().any(|(other, there)| other == text && there != taken))
}

pub(super) fn list_value(p: &PropertyMap, key: &str) -> Option<Vec<String>> {
    p.get_string_list_compat(key)
}

fn hash(text: &str) -> u64 {
    // (FNV-1a: the same in every process)
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The copy or the move constructor that a macro declares (`DECLARE_COPY(Text)`): every class has them, written or not, and a choice among
/// the others by the number of arguments does not count them.
pub(crate) fn declares_copy(p: &PropertyMap) -> bool {
    let leaf = |t: &str| t.split('<').next().unwrap_or("").rsplit("::").next().unwrap_or("").trim().to_owned();
    let (Some(class), Some(name), Some(signature)) = (p.get_string("parent_class").map(leaf).or_else(|| p.get_string("name").and_then(|n| n.rsplit("::").nth(1)).map(leaf)), p.get_string("name").map(leaf), p.get_string("cpp_parameter_signature").or_else(|| p.get_string("signature"))) else { return false };
    if p.get_bool(OF_MACRO) != Some(true) || class != name {
        return false;
    }
    let Some(list) = signature.find('(').and_then(|open| Some(&signature[open + 1..signature.rfind(')')?])) else { return false };
    let bare = list.trim().trim_start_matches("const ");
    !list.contains(',') && bare.split(['&', ' ']).next().is_some_and(|t| leaf(t) == class)
}

pub(super) fn materialize(graph: &mut CodeGraph) {
    let mut macros: HashMap<String, Vec<Macro>> = HashMap::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut files: Vec<(NodeId, String, String)> = Vec::new();
    let mut stale: BTreeMap<(String, String), Vec<NodeId>> = BTreeMap::new();
    let mut before: Vec<(NodeId, String)> = Vec::new();
    let mut with_locals: HashMap<NodeId, String> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        if let Some(raw) = p.get_string(BEFORE) {
            before.push((id, raw.to_owned()));
        }
        if let Some(raw) = p.get_string(LOCALS) {
            with_locals.insert(id, raw.to_owned());
        }
        let Some(path) = p.get_string("path") else { continue };
        if let Some(key) = p.get_string(USE) {
            stale.entry((path.to_owned(), key.to_owned())).or_default().push(id);
        }
        if n.node_type == NodeType::Generic && p.get_bool("is_macro") == Some(true) {
            let Some(name) = p.get_string("name") else { continue };
            names.insert(name.to_owned());
            macros.entry(name.to_owned()).or_default().push(Macro {
                path: path.to_owned(),
                line: p.get_int("line_start").unwrap_or(0),
                parameters: (p.get_string("macro_kind") == Some("function")).then(|| list_value(p, "parameters").unwrap_or_default()),
                body: p.get_string("cpp_macro_body").map(str::to_owned),
                held: None,
                conditions: p.get_string("cpp_conditions").unwrap_or("").to_owned(),
            });
        } else if unit_file(n).is_some() && p.get_string("language") == Some("cpp") {
            if let Some(raw) = p.get_string("cpp_macro_uses") {
                files.push((id, path.to_owned(), raw.to_owned()));
            }
        }
    }
    let writing: HashSet<&str> = macros.iter().filter(|(_, all)| all.iter().any(may_write)).map(|(name, _)| name.as_str()).collect();
    let mut uses: Vec<(NodeId, String, Vec<MacroUse>)> = files.into_iter().filter_map(|(id, path, raw)| {
        let mut all: Vec<MacroUse> = serde_json::from_str(&raw).ok()?;
        all.retain(|u| writing.contains(u.name.as_str()));
        (!all.is_empty()).then_some((id, path, all))
    }).collect();
    uses.sort_by(|a, b| a.1.cmp(&b.1));
    if uses.is_empty() && stale.is_empty() && before.is_empty() && with_locals.is_empty() {
        return;
    }
    drop(writing);
    let build = super::instances::plain_build(names);
    for m in macros.values_mut().flatten().filter(|m| !m.conditions.is_empty()) {
        m.held = build(&m.conditions);
    }
    // `(file, class)` -> the macros used in it: whether every use was read
    let mut in_class: HashMap<(NodeId, usize), BTreeMap<String, bool>> = HashMap::new();
    let mut made: Vec<(NodeId, Made)> = Vec::new();
    let mut locals: BTreeMap<NodeId, Vec<Value>> = BTreeMap::new();
    // the uses that are declarations of their own at namespace scope
    let mut alone: BTreeMap<NodeId, Vec<(usize, usize)>> = BTreeMap::new();
    let mut units = TranslationUnits::new(graph);
    for (file, path, all) in &uses {
        let visible = units.visible(path).unwrap_or_else(|| units.closure(path));
        let mut source: Option<Option<String>> = None;
        for u in all {
            let mean = |name: &str| meaning(&macros, &visible, path, u.line as i64, name);
            if let Some(end) = u.block {
                if matches!(mean(&u.name), Meaning::Macro(d) if d.parameters.is_some() == u.arguments.is_some()) {
                    if let Some(text) = expand(&u.name, u.arguments.as_deref(), &mean).filter(|t| t.contains(' ')) {
                        locals.entry(*file).or_default().extend(codegraph_cpp::declared_locals(&text).into_iter().map(|(name, e)| json!([name, u.line, end, e])));
                    }
                }
                continue;
            }
            let one = expand_use(path, u, &mean, &mut || source.get_or_insert_with(|| std::fs::read_to_string(path).ok()).clone());
            if let Some(class) = u.class {
                // (the name of a function of the class is no macro)
                if !matches!(mean(&u.name), Meaning::Name) {
                    *in_class.entry((*file, class)).or_default().entry(u.name.clone()).or_insert(true) &= one.is_some();
                }
            }
            if let Some(one) = one {
                if u.class.is_none() && u.body.is_none() {
                    alone.entry(*file).or_default().push((u.start, u.end));
                }
                made.push((*file, one));
            }
        }
    }
    let mut told: Vec<NodeId> = locals.keys().chain(with_locals.keys()).copied().collect();
    told.sort_unstable();
    told.dedup();
    for id in told {
        let now = locals.get(&id).map(|all| Value::from(all.clone()).to_string());
        if now.as_ref() == with_locals.get(&id) {
            continue;
        }
        if let Ok(node) = graph.get_node_mut(id) {
            node.properties.remove(LOCALS);
        }
        let _ = graph.update_node_properties(id, now.map_or_else(PropertyMap::new, |raw| PropertyMap::new().with(LOCALS, raw)));
    }
    // (without a `;` the parser reads the use as the start of the declaration after it: `DEFINE_X(a)\nint f() {…}`)
    let mut joined: HashMap<(String, i64), Vec<NodeId>> = HashMap::new();
    for (id, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Function) {
        if let (Some(path), Some(start)) = (n.properties.get_string("path"), n.properties.get_int(JOINED).or_else(|| n.properties.get_int("declaration_start_byte"))) {
            joined.entry((path.to_owned(), start)).or_default().push(id);
        }
    }
    for (file, uses_of) in &alone {
        let Ok(path) = graph.get_node(*file).map(|n| n.properties.get_string("path").unwrap_or("").to_owned()) else { continue };
        let taken: Vec<(usize, usize)> = uses_of.iter().copied().filter(|(start, _)| joined.get(&(path.clone(), *start as i64)).into_iter().flatten().any(|id| graph.get_node(*id).is_ok_and(|n| {
            !n.properties.contains_key(OF_MACRO) && n.properties.get_int("declaration_end_byte").is_some_and(|end| end > uses_of.iter().find(|u| u.0 == *start).map_or(0, |u| u.1) as i64)
        }))).collect();
        if !taken.is_empty() {
            made.extend(apart(&path, &taken).into_iter().map(|m| (*file, m)));
        }
    }
    drop(joined);
    // what earlier runs added to the lists of classes and files
    let mut restored: HashMap<NodeId, HashMap<String, Option<Vec<String>>>> = before.into_iter()
        .map(|(id, raw)| (id, serde_json::from_str(&raw).unwrap_or_default())).collect();
    let kept: HashSet<(String, String)> = made.iter().map(|(_, m)| (m.path.clone(), m.key.clone())).collect();
    for (key, ids) in stale.iter().filter(|(key, _)| !kept.contains(*key)) {
        let _ = key;
        for id in ids {
            put_back(graph, *id);
        }
    }
    // the classes and the functions of the files by the place where they start
    let paths: HashSet<&str> = made.iter().map(|(_, m)| m.path.as_str()).collect();
    let mut at: HashMap<(String, i64, bool), Vec<(NodeId, i64)>> = HashMap::new();
    for (id, n) in graph.iter_nodes().filter(|(_, n)| matches!(n.node_type, NodeType::Class | NodeType::Function) && !n.properties.contains_key(USE)) {
        let p = &n.properties;
        let (Some(path), Some(start)) = (p.get_string("path").filter(|p| paths.contains(p)), p.get_int("declaration_start_byte")) else { continue };
        at.entry((path.to_owned(), start, n.node_type == NodeType::Class)).or_default().push((id, p.get_int("declaration_end_byte").unwrap_or(start)));
    }
    let mut lists: BTreeMap<NodeId, HashMap<&'static str, Vec<String>>> = BTreeMap::new();
    let mut class_macros: HashMap<NodeId, Vec<String>> = HashMap::new();
    let classes_at: Vec<(String, i64, NodeId, i64)> = {
        let mut all: Vec<_> = at.iter().filter(|((.., class), _)| *class).flat_map(|((path, start, _), ids)| ids.iter().map(move |(id, end)| (path.clone(), *start, *id, *end))).collect();
        all.sort();
        all
    };
    // (the parser may start a class at its attributes or at its `template`)
    let class_of = |path: &str, keyword: usize| -> Option<NodeId> {
        let keyword = keyword as i64;
        at.get(&(path.to_owned(), keyword, true)).and_then(|ids| ids.first()).map(|(id, _)| *id)
            .or_else(|| classes_at.iter().filter(|(p, start, _, end)| p == path && *start <= keyword && keyword < *end && keyword - start < 400).min_by_key(|(_, start, ..)| keyword - start).map(|(_, _, id, _)| *id))
    };
    let file_path: HashMap<NodeId, &str> = uses.iter().map(|(id, path, _)| (*id, path.as_str())).collect();
    for ((file, class), all) in &in_class {
        if let Some(id) = class_of(file_path[file], *class) {
            class_macros.entry(id).or_default().extend(all.iter().filter(|(_, read)| **read).map(|(name, _)| name.clone()));
        }
    }
    for (file, m) in made {
        let owner = match m.class {
            Some(class) => match class_of(&m.path, class) { Some(id) => id, None => continue },
            None => file,
        };
        let sums = lists.entry(owner).or_default();
        for (key, names) in &m.lists {
            sums.entry(key).or_default().extend(names.iter().cloned());
        }
        if stale.contains_key(&(m.path.clone(), m.key.clone())) {
            continue;
        }
        add(graph, m, owner, file, &at);
    }
    write_lists(graph, lists, &mut restored, class_macros);
}

/// The use `u` expanded and read; None when it writes no declaration or cannot be known.
fn expand_use(path: &str, u: &MacroUse, mean: &dyn Fn(&str) -> Meaning, source: &mut dyn FnMut() -> Option<String>) -> Option<Made> {
    if !matches!(mean(&u.name), Meaning::Macro(d) if d.parameters.is_some() == u.arguments.is_some()) {
        return None;
    }
    let text = expand(&u.name, u.arguments.as_deref(), mean)?;
    if text.is_empty() {
        // (a macro that writes nothing is read)
        return u.class.map(|class| Made { path: path.to_owned(), key: String::new(), nodes: Vec::new(), edges: Vec::new(), of_scope: HashSet::new(), class: Some(class), lists: Vec::new(), body: None, name: u.name.clone() });
    }
    if !declares(&text, u.body.is_some()) {
        return None;
    }
    // (a body of more than 256 KiB is no function written by hand)
    let file = u.body.filter(|(open, close)| close - open < 1 << 18).and_then(|_| source());
    let whole = written(u, &text, file.as_deref())?;
    let mut graph = CodeGraph::in_memory().ok()?;
    let parser = codegraph_cpp::CppParser::new();
    let info = parser.parse_source(&whole.source, Path::new(path), &mut graph).ok()?;
    let file_node = graph.get_node(info.file_id).ok()?;
    if u.body.is_none() && file_node.properties.get_string("parse_status") != Some("complete") {
        return None;
    }
    // where the text of the macro starts, and where the body of the file does
    let body_at = u.body.map(|(open, _)| open as i64 - whole.shift);
    let text_at = whole.source.find(&text).map(|p| p as i64)?;
    let mut made = Made {
        path: path.to_owned(), key: format!("{}:{:x}", u.start, hash(&whole.source)), nodes: Vec::new(), edges: Vec::new(), of_scope: HashSet::new(), class: u.class,
        lists: Vec::new(), body: body_at.map(|_| (u.start as i64, whole.shift)), name: u.name.clone(),
    };
    let bytes = |p: &PropertyMap| p.get_int("declaration_start_byte").zip(p.get_int("declaration_end_byte"));
    // the class around the use, as this source has it
    let around = u.class.and_then(|_| {
        graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Class)
            .filter(|(_, n)| bytes(&n.properties).is_some_and(|(start, end)| start < text_at && end > text_at + text.len() as i64)).max_by_key(|(_, n)| bytes(&n.properties))
            .map(|(id, n)| (id, n.properties.clone()))
    });
    if u.class.is_some() && around.is_none() {
        return None;
    }
    made.of_scope.insert(info.file_id);
    if let Some((id, p)) = &around {
        made.of_scope.insert(*id);
        let own = p.get_string("name").unwrap_or("").rsplit("::").next().unwrap_or("").split('<').next().unwrap_or("").trim().to_owned();
        for key in CLASS_LISTS {
            let names: Vec<String> = list_value(p, key).unwrap_or_default().into_iter().filter(|n| key != "cpp_member_names" || *n != own).collect();
            if !names.is_empty() {
                made.lists.push((key, names));
            }
        }
    } else {
        for key in FILE_LISTS {
            if let Some(names) = list_value(&file_node.properties, key).filter(|l| !l.is_empty()) {
                made.lists.push((key, names));
            }
        }
    }
    let mut any = false;
    for (id, n) in graph.iter_nodes() {
        let mut p = n.properties.clone();
        if !matches!(n.node_type, NodeType::Function | NodeType::Class | NodeType::Type | NodeType::Variable | NodeType::Interface) || made.of_scope.contains(&id) {
            continue;
        }
        let place = bytes(&p);
        if place.is_some_and(|(start, end)| start < text_at && end > text_at) {
            // (a class further out)
            continue;
        }
        let mut in_macro = true;
        let (mut start, mut end) = (u.start as i64, u.end as i64);
        let (mut line, mut last) = (u.line as i64, u.last_line as i64);
        if let Some(body) = body_at {
            match place {
                // what the body itself holds is in the graph already
                Some((from, _)) if from >= body => continue,
                None if p.get_int("line_start").unwrap_or(0) > u.last_line as i64 => continue,
                Some((_, to)) if to > body && n.node_type == NodeType::Function => {
                    in_macro = false;
                    end = to + whole.shift;
                    last = p.get_int("line_end").unwrap_or(last);
                }
                _ => {}
            }
        }
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        line = line.min(last);
        p = p.with("line_start", line).with("line_end", last.max(line)).with(USE, made.key.clone()).with("cpp_macro_name", u.name.clone());
        if place.is_some() {
            p = p.with("declaration_start_byte", start).with("declaration_end_byte", end);
        }
        if in_macro {
            p = p.with(OF_MACRO, true);
        }
        any |= matches!(n.node_type, NodeType::Function | NodeType::Class | NodeType::Type);
        made.nodes.push((id, n.node_type, p));
    }
    made.nodes.sort_by_key(|(id, ..)| *id);
    for (_, e) in graph.iter_edges() {
        if matches!(e.edge_type, EdgeType::Contains | EdgeType::Calls | EdgeType::Extends | EdgeType::Implements) {
            made.edges.push((e.source_id, e.target_id, e.edge_type, e.properties.clone()));
        }
    }
    made.edges.sort_by_key(|(a, b, t, p)| (*a, *b, format!("{t:?}"), p.get_string("call_site_id").unwrap_or("").to_owned()));
    // (a use that only writes fields still completes its class)
    (any || u.class.is_some()).then_some(made)
}

/// On an edge of a source read apart: where the function it reaches starts in the file.
const KNOWN: &str = "cpp_macro_target_start";

/// The functions of `path` that the parser joined with the uses `taken` before them, read again without those.
fn apart(path: &str, taken: &[(usize, usize)]) -> Vec<Made> {
    let Ok(source) = std::fs::read_to_string(path) else { return Vec::new() };
    let mut bytes = source.into_bytes();
    for (start, end) in taken {
        let Some(range) = bytes.get_mut(*start..*end) else { return Vec::new() };
        range.iter_mut().filter(|b| !matches!(**b, b'\n' | b'\r')).for_each(|b| *b = b' ');
    }
    let Ok(source) = String::from_utf8(bytes) else { return Vec::new() };
    let Ok(mut read) = CodeGraph::in_memory() else { return Vec::new() };
    let Ok(info) = codegraph_cpp::CppParser::new().parse_source(&source, Path::new(path), &mut read) else { return Vec::new() };
    let mut out = Vec::new();
    for (start, end) in taken {
        let Some(next) = source[*end..].find(|c: char| !c.is_whitespace() && c != ';').map(|i| (end + i) as i64) else { continue };
        let found = read.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Function && n.properties.get_int("declaration_start_byte") == Some(next)).min_by_key(|(id, _)| *id);
        let Some((id, node)) = found else { continue };
        let last = node.properties.get_int("declaration_end_byte").unwrap_or(next) as usize;
        let key = format!("{start}+{:x}", hash(source.get(next as usize..last).unwrap_or("")));
        let mut edges = Vec::new();
        for (_, e) in read.iter_edges() {
            if e.target_id == id && e.edge_type == EdgeType::Contains {
                edges.push((info.file_id, id, EdgeType::Contains, e.properties.clone()));
            } else if e.source_id == id && e.edge_type == EdgeType::Calls {
                let Some(there) = read.get_node(e.target_id).ok().and_then(|n| n.properties.get_int("declaration_start_byte")) else { continue };
                edges.push((id, e.target_id, EdgeType::Calls, e.properties.clone().with(KNOWN, there)));
            }
        }
        out.push(Made {
            path: path.to_owned(), key: key.clone(), nodes: vec![(id, NodeType::Function, node.properties.clone().with(USE, key).with(JOINED, *start as i64))], edges,
            of_scope: HashSet::from([info.file_id]), class: None, lists: Vec::new(), body: Some((*start as i64, 0)), name: String::new(),
        });
    }
    out
}

/// The nodes and the edges of a use go into the graph, below `owner` (the class around it, or the file).
fn add(graph: &mut CodeGraph, m: Made, owner: NodeId, file: NodeId, at: &HashMap<(String, i64, bool), Vec<(NodeId, i64)>>) {
    let mut ids: HashMap<NodeId, NodeId> = HashMap::new();
    let replaced = m.body.and_then(|(start, _)| {
        let there = at.get(&(m.path.clone(), start, false))?;
        there.iter().map(|(id, _)| *id).find(|id| m.name.is_empty() || graph.get_node(*id).is_ok_and(|n| n.properties.get_string("name").is_some_and(|name| name.rsplit("::").next() == Some(m.name.as_str()))))
    });
    for (id, node_type, mut p) in m.nodes {
        if let Some(old) = replaced.filter(|_| m.body.is_some() && node_type == NodeType::Function && !p.contains_key(OF_MACRO)) {
            p = p.with(REPLACED, saved(graph, old));
            let _ = graph.delete_node(old);
        }
        if let Ok(new) = graph.add_node(node_type, p) {
            ids.insert(id, new);
        }
    }
    let scope = |id: &NodeId| if m.of_scope.contains(id) { Some(owner) } else { None };
    for (from, to, edge_type, p) in m.edges {
        // (a call of a function of the file that is in the graph already)
        let known = || p.get_int(KNOWN).and_then(|start| at.get(&(m.path.clone(), start, false))).and_then(|all| all.first()).map(|(id, _)| *id).filter(|id| graph.get_node(*id).is_ok());
        let Some(target) = ids.get(&to).copied().or_else(known) else { continue };
        let mut p = p;
        p.remove(KNOWN);
        let source = ids.get(&from).copied().or_else(|| scope(&from).map(|s| if edge_type == EdgeType::Contains { s } else { file }));
        let Some(source) = source else { continue };
        let _ = graph.add_edge(source, target, edge_type, p);
    }
}

/// A node and what holds it, to be put back.
fn saved(graph: &CodeGraph, id: NodeId) -> String {
    let Ok(node) = graph.get_node(id) else { return String::new() };
    let edges: Vec<Value> = graph.iter_edges().filter(|(_, e)| e.source_id == id && (e.edge_type == EdgeType::Contains || e.properties.get_string("resolver") == Some("cpp_local_v1")) || e.target_id == id && e.edge_type == EdgeType::Contains)
        .map(|(_, e)| json!({"from": e.source_id, "to": e.target_id, "type": e.edge_type, "properties": e.properties})).collect();
    json!({"id": id, "properties": node.properties, "edges": edges}).to_string()
}

/// What a use wrote goes away; the node it took the place of comes back.
fn put_back(graph: &mut CodeGraph, id: NodeId) {
    let kept = graph.get_node(id).ok().and_then(|n| n.properties.get_string(REPLACED).and_then(|raw| serde_json::from_str::<Value>(raw).ok()));
    let _ = graph.delete_node(id);
    let Some(kept) = kept else { return };
    let (Some(old), Ok(properties)) = (kept["id"].as_u64(), serde_json::from_value::<PropertyMap>(kept["properties"].clone())) else { return };
    let Ok(new) = graph.add_node(NodeType::Function, properties) else { return };
    for e in kept["edges"].as_array().into_iter().flatten() {
        let end = |key: &str| e[key].as_u64().map(|x| if x == old { new } else { x });
        let (Some(from), Some(to), Ok(edge_type), Ok(p)) = (end("from"), end("to"), serde_json::from_value::<EdgeType>(e["type"].clone()), serde_json::from_value::<PropertyMap>(e["properties"].clone())) else { continue };
        if graph.get_node(from).is_ok() && graph.get_node(to).is_ok() {
            let _ = graph.add_edge(from, to, edge_type, p);
        }
    }
}

/// The names written by macros join those of their class or file.
fn write_lists(graph: &mut CodeGraph, lists: BTreeMap<NodeId, HashMap<&'static str, Vec<String>>>, restored: &mut HashMap<NodeId, HashMap<String, Option<Vec<String>>>>, class_macros: HashMap<NodeId, Vec<String>>) {
    let mut ids: Vec<NodeId> = lists.keys().copied().chain(restored.keys().copied()).chain(class_macros.keys().copied()).collect();
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        let Ok(node) = graph.get_node(id) else { continue };
        let mut p = node.properties.clone();
        let before = restored.remove(&id).unwrap_or_default();
        for (key, value) in &before {
            match value {
                Some(list) => p = p.with(key.as_str(), list.clone()),
                None => { p.remove(key); }
            }
        }
        p.remove(BEFORE);
        p.remove(WRITTEN);
        let mut kept: BTreeMap<&str, Option<Vec<String>>> = BTreeMap::new();
        let mut sums: Vec<_> = lists.get(&id).into_iter().flatten().collect();
        sums.sort();
        for (key, names) in sums {
            let own = list_value(&p, key);
            let mut all = own.clone().unwrap_or_default();
            // (the two lists of the fields go together, entry by entry)
            let paired = key.starts_with("cpp_field_");
            for name in names {
                if paired || !all.contains(name) {
                    all.push(name.clone());
                }
            }
            if !paired {
                all.sort();
            }
            if Some(&all) != own.as_ref() {
                kept.insert(key, own);
                p = p.with(*key, all);
            }
        }
        if !kept.is_empty() {
            p = p.with(BEFORE, serde_json::to_string(&kept).unwrap_or_default());
        }
        if let Some(names) = class_macros.get(&id).filter(|n| !n.is_empty()) {
            p = p.with(WRITTEN, PropertyValue::StringList(names.clone()));
        }
        let same = p.len() == node.properties.len() && p.iter().all(|(k, v)| node.properties.get(k) == Some(v));
        if !same {
            if let Ok(node) = graph.get_node_mut(id) {
                node.properties = p.clone();
            }
            let _ = graph.update_node_properties(id, p);
        }
    }
}

/// a variable that a macro declares in a function body, with the lines where it is in force.
pub(super) struct Local {
    pub name: String,
    pub lines: (i64, i64),
    pub value: Value,
}

pub(super) fn locals_of(graph: &CodeGraph) -> HashMap<String, Vec<Local>> {
    graph.iter_nodes().filter_map(|(_, n)| {
        let all: Vec<(String, i64, i64, Value)> = serde_json::from_str(n.properties.get_string(LOCALS)?).ok()?;
        Some((n.properties.get_string("path")?.to_owned(), all.into_iter().map(|(name, from, to, value)| Local { name, lines: (from, to), value }).collect()))
    }).collect()
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! `cpp_local_v1` binds a call to the
//! unique definition of its file; a repository header may add overloads with the same qualified name
//! that the file includes (AnyPS5 `ActiveMaskImplies(IrValue*, …)` inline overloads), and overload
//! resolution may pick one of those. Such an edge is not proven: it becomes an unresolved site
//! (`overload_set_unproven`). Only headers the caller's file reaches through its `#include`s count
//! (a header is reached when its path ends with the included name), transitively.
//! the demoted sites are appended to the caller's
//! `unresolved_call_sites` in source order (file, line, column, end, call site id), not in the order of the
//! graph's edge map, which is a `HashMap` iterated in a different order by every process.
//! a `cpp_local_v1` edge to a function
//! template (`template_target`) holds only if no other C++ definition of the repository has the same qualified name
//! (template arguments ignored: explicit specializations, overloads in any file); otherwise the site is
//! `overloaded_template`.
//! that uniqueness is
//! judged in the files visible to the site (its translation units through `#include`), not the whole repository.
//! a method edge whose class bodies were proven only after blanking macro forms
//! (`class_parameter_macros`, `class_specifier_macros`) holds when every name is defined in the files visible to the
//! site as a macro of that kind and in no other way there; otherwise the site is `class_scope_unproven`.
//! out-of-line member definitions (`void C::m() {…}`,
//! also in another file than the class) get `References` to their class and `Implements` to their in-class
//! declaration (`cpp_out_of_line_v1`).
use crate::watcher::type_flow::{cpp_select, CppName};
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// A name without its template argument lists (`ns::f<int>` -> `ns::f`), the leading `::` dropped.
fn plain_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut depth = 0usize;
    for c in name.trim_start_matches("::").chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// the edges of this module or of the crate that the common type-flow pass refuses (a nearer declaration
/// hides the function, a macro replaces it, the arguments' namespaces bring another): the calls are open again.
pub(crate) fn refuse(graph: &mut CodeGraph, edges: &[codegraph::EdgeId]) {
    let mut demoted = Vec::new();
    for id in edges {
        let Ok(edge) = graph.get_edge(*id) else { continue };
        let (caller, site) = (edge.source_id, demoted_site(&edge.properties, "lookup_unproven"));
        let local = edge.properties.get_string("resolver") == Some("cpp_local_v1");
        let Ok(node) = graph.get_node(caller) else { continue };
        if local {
            // the sites before the cross-file pass are the ones a later run starts from
            if !node.properties.contains_key(ORIGINAL) {
                let before = node.properties.get_string(CROSS_FILE_ORIGINAL).and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .and_then(|v| v["sites"].as_str().map(str::to_owned));
                if let Some(before) = before {
                    let props = node.properties.clone().with(ORIGINAL, before);
                    let _ = graph.update_node_properties(caller, props);
                }
            }
            demoted.push((*id, caller, site));
            continue;
        }
        // (the cross-file pass restores its own sites)
        let mut sites: Vec<Value> = node.properties.get_string("unresolved_call_sites").and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        sites.push(site);
        let names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        let props = node.properties.clone()
            .with("unresolved_count", sites.len() as i64)
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap_or_default());
        let _ = graph.delete_edge(*id);
        let _ = graph.update_node_properties(caller, props);
    }
    apply(graph, demoted);
}

/// The site of a demoted `cpp_local_v1` edge.
fn demoted_site(p: &codegraph::PropertyMap, reason: &str) -> Value {
    let binding = p.get_string("binding").unwrap_or("");
    let mut site = json!({
        "callee": binding.rsplit("::").next().unwrap_or(binding),
        "line": p.get_int("call_site_line"), "column": p.get_int("call_site_column"),
        "endLine": p.get_int("call_site_end_line"), "endColumn": p.get_int("call_site_end_column"),
        "callSiteId": p.get_string("call_site_id"), "isDirect": true, "reason": reason,
    });
    // a demoted lambda call stays `deferred_body` for the common pass
    if p.get_bool("cpp_in_lambda") == Some(true) {
        site["lambdaReason"] = json!(reason);
        site["reason"] = json!("deferred_body");
    }
    site
}

/// (edge property listing the blanked names, file property listing the
/// definitions of that kind)
const MACRO_KINDS: [(&str, &str); 2] =
    [("class_parameter_macros", "cpp_parameter_macros"), ("class_specifier_macros", "cpp_specifier_macros")];

const HEADER_EXTENSIONS: [&str; 11] = ["h", "hh", "hpp", "hxx", "h++", "inl", "ipp", "tpp", "inc", "tcc", "txx"];

fn is_header(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| HEADER_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// the files a C/C++ site may see: its file and the closure of its
/// `#include`s (every repository file whose path ends with the included name, as); for a header, also the
/// source files reaching it and their closures. None for a header no source file reaches (repository rule).
pub(crate) struct TranslationUnits {
    includes: HashMap<String, Vec<String>>,
    by_base: HashMap<String, Vec<String>>,
    sources: Vec<String>,
    closures: HashMap<String, HashSet<String>>,
    visibles: HashMap<String, Option<HashSet<String>>>,
    /// (a header, the header that holds a copy of what it gives), both of one name
    copies: HashSet<(String, String)>,
}

/// The C/C++ files of the translation units: C and C++ files, and the `.h`
/// headers another parser (Objective-C) read.
fn unit_file(node: &codegraph::Node) -> Option<&str> {
    let path = node.properties.get_string("path")?;
    let language = node.properties.get_string("language");
    (node.node_type == NodeType::CodeFile
        && (matches!(language, Some("c" | "cpp")) || (language == Some("objc") && path.ends_with(".h"))))
    .then_some(path)
}

/// every C, C++ and Objective-C file (Objective-C `.m`/`.mm` too, for `#import`s of attribute macros).
pub(crate) fn cfamily_file(node: &codegraph::Node) -> Option<&str> {
    let path = node.properties.get_string("path")?;
    (node.node_type == NodeType::CodeFile && matches!(node.properties.get_string("language"), Some("c" | "cpp" | "objc")))
        .then_some(path)
}

impl TranslationUnits {
    pub(crate) fn new(graph: &CodeGraph) -> Self {
        Self::with_files(graph, unit_file)
    }

    /// The translation units over the files `unit` selects (all C-family files).
    pub(crate) fn with_files(graph: &CodeGraph, unit: fn(&codegraph::Node) -> Option<&str>) -> Self {
        let mut includes: HashMap<String, Vec<String>> = HashMap::new();
        for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
            let (Ok(file), Ok(module)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
            if let (Some(path), Some(name)) = (unit(file), module.properties.get_string("name")) {
                includes.entry(path.to_owned()).or_default().push(name.to_owned());
            }
        }
        let mut by_base: HashMap<String, Vec<String>> = HashMap::new();
        let mut sources = Vec::new();
        for (_, node) in graph.iter_nodes() {
            let Some(path) = unit(node) else { continue };
            let base = path.rsplit('/').next().unwrap_or(path).to_owned();
            let entry = by_base.entry(base).or_default();
            if !entry.iter().any(|p| p == path) {
                entry.push(path.to_owned());
            }
            if !is_header(path) {
                sources.push(path.to_owned());
            }
        }
        sources.sort();
        sources.dedup();
        let mut units = Self { includes, by_base, sources, closures: HashMap::new(), visibles: HashMap::new(), copies: HashSet::new() };
        units.find_copies(graph);
        units
    }

    /// a library that also keeps the whole of itself in one header (`single_include/lib.hpp`): a translation unit
    /// reads one of the two. The pairs of headers one `#include` may denote where most of what the smaller declares is in the other too.
    fn find_copies(&mut self, graph: &CodeGraph) {
        let names: HashSet<&String> = self.includes.values().flatten().collect();
        let mut groups: Vec<Vec<String>> = names.into_iter().filter_map(|name| {
            let mut all: Vec<String> = self.candidates(name).into_iter().filter(|f| is_header(f)).collect();
            all.sort();
            (2..=4).contains(&all.len()).then_some(all)
        }).collect();
        groups.sort();
        groups.dedup();
        if groups.is_empty() {
            return;
        }
        let mut declared: HashMap<&str, HashSet<u64>> = HashMap::new();
        for (_, n) in graph.iter_nodes().filter(|(_, n)| matches!(n.node_type, NodeType::Function | NodeType::Class)) {
            use std::hash::{Hash, Hasher};
            let p = &n.properties;
            let (Some(path), Some(name)) = (p.get_string("path").filter(|p| is_header(p)), p.get_string("name")) else { continue };
            let mut key = std::collections::hash_map::DefaultHasher::new();
            (name.rsplit("::").next(), p.get_string("cpp_parameter_signature")).hash(&mut key);
            declared.entry(path).or_default().insert(key.finish());
        }
        let mut found = HashSet::new();
        for group in groups {
            let given: Vec<(usize, HashSet<u64>)> = group.iter().map(|f| {
                let files = self.closure(f);
                (files.len(), files.iter().filter_map(|f| declared.get(f.as_str())).flatten().copied().collect())
            }).collect();
            for (i, j) in (0..group.len()).flat_map(|i| (i + 1..group.len()).map(move |j| (i, j))) {
                let least = given[i].1.len().min(given[j].1.len());
                if least >= 10 && given[i].1.intersection(&given[j].1).count() * 10 >= least * 8 {
                    // (the sources it was made from are the ones read and changed: more files, then the shorter path)
                    let order = |k: usize| (std::cmp::Reverse(given[k].0), group[k].len(), group[k].clone());
                    let (first, copy) = if order(i) <= order(j) { (i, j) } else { (j, i) };
                    found.insert((group[first].clone(), group[copy].clone()));
                }
            }
        }
        self.copies = found;
        self.closures.clear();
    }

    /// [`Self::candidates`] for an `#include` written in the file `from`: of two copies, the one in a folder of `from`, or the original.
    fn included(&self, from: &str, name: &str) -> Vec<String> {
        let all = self.candidates(name);
        if all.len() < 2 || self.copies.is_empty() {
            return all;
        }
        let shared = |f: &str| f.split('/').zip(from.split('/')).take_while(|(a, b)| a == b).count();
        let copy = |f: &String| all.iter().any(|other| {
            let (ours, theirs) = (shared(f), shared(other));
            self.copies.contains(&(other.clone(), f.clone())) && ours <= theirs || self.copies.contains(&(f.clone(), other.clone())) && ours < theirs
        });
        all.iter().filter(|f| !copy(f)).cloned().collect()
    }

    /// the repository files an `#include "name"` may denote: every file whose path ends with `/name` (or is `name`)
    fn candidates(&self, name: &str) -> Vec<String> {
        // (`../src/a.h`: the folder it starts from is not looked at, as for any other name)
        let name = name.rsplit("../").next().unwrap_or(name).trim_start_matches("./");
        let suffix = format!("/{name}");
        let base = name.rsplit('/').next().unwrap_or(name);
        self.by_base
            .get(base)
            .into_iter()
            .flatten()
            .filter(|candidate| candidate.ends_with(&suffix) || *candidate == name)
            .cloned()
            .collect()
    }

    /// the file and every file its `#include`s reach, transitively (cycles stop)
    pub(crate) fn closure(&mut self, from: &str) -> HashSet<String> {
        if let Some(found) = self.closures.get(from) {
            return found.clone();
        }
        let mut seen: HashSet<String> = HashSet::from([from.to_owned()]);
        let mut stack = vec![from.to_owned()];
        while let Some(file) = stack.pop() {
            for name in self.includes.get(&file).cloned().into_iter().flatten() {
                for candidate in self.included(&file, &name) {
                    if seen.insert(candidate.clone()) {
                        stack.push(candidate);
                    }
                }
            }
        }
        self.closures.insert(from.to_owned(), seen.clone());
        seen
    }

    pub(crate) fn visible(&mut self, file: &str) -> Option<HashSet<String>> {
        if let Some(found) = self.visibles.get(file) {
            return found.clone();
        }
        let mut visible = self.closure(file);
        let mut reached = !is_header(file);
        if !reached {
            for source in self.sources.clone() {
                let unit = self.closure(&source);
                if unit.contains(file) {
                    reached = true;
                    visible.extend(unit);
                }
            }
        }
        let found = reached.then_some(visible);
        self.visibles.insert(file.to_owned(), found.clone());
        found
    }
}

/// the crate edges a previous run demoted (target, properties), kept on
/// the caller with its sites before that run.
const DEMOTED: &str = "cpp_demoted_edges";
/// on a `cpp_local_v1` edge that converts an argument, what is known of its arguments.
const CONVERTING: &str = "cpp_site";
const ORIGINAL: &str = "cpp_original_sites";

/// the edges demoted by the previous run come back and the callers get
/// their sites back, so every run judges the crate's edges against the current graph (a changed header).
fn restore(graph: &mut CodeGraph) {
    let callers: Vec<NodeId> =
        graph.iter_nodes().filter(|(_, n)| n.properties.contains_key(DEMOTED)).map(|(id, _)| id).collect();
    for caller in callers {
        let Ok(node) = graph.get_node(caller) else { continue };
        let edges: Vec<Value> = serde_json::from_str(node.properties.get_string(DEMOTED).unwrap_or("[]")).unwrap_or_default();
        let original = node.properties.get_string(ORIGINAL).unwrap_or("[]").to_owned();
        for edge in edges {
            let (Some(target), Ok(properties)) =
                (edge["target"].as_u64(), serde_json::from_value::<codegraph::PropertyMap>(edge["properties"].clone()))
            else {
                continue;
            };
            if graph.get_node(target).is_ok() {
                let _ = graph.add_edge(caller, target, EdgeType::Calls, properties);
            }
        }
        let sites: Vec<Value> = serde_json::from_str(&original).unwrap_or_default();
        let names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        if let Ok(node) = graph.get_node_mut(caller) {
            node.properties.remove(DEMOTED);
            node.properties.remove(ORIGINAL);
        }
        // (the update persists the whole node, without the two keys)
        let props = codegraph::PropertyMap::new()
            .with("unresolved_call_sites", original)
            .with("unresolved_calls", names)
            .with("unresolved_count", sites.len() as i64);
        let _ = graph.update_node_properties(caller, props);
    }
}

/// the namespace of a qualified function name (`""` when global), template arguments aside
/// (`a::f<b::c>` -> `a`).
fn target_namespace(name: &str) -> &str {
    let plain = &name[..name.find('<').unwrap_or(name.len())];
    plain.rsplit_once("::").map_or("", |(namespace, _)| namespace)
}

/// `name` is `namespace` or nested in it (`""`: every namespace).
fn within(name: &str, namespace: &str) -> bool {
    namespace.is_empty()
        || name == namespace
        || name.strip_prefix(namespace).is_some_and(|rest| rest.starts_with("::"))
}

/// the generated headers the C++ files include (`eva/v1/model.pb.h`) that are not in the repository, read
/// from their `.proto` files.
fn generated_protos(units: &TranslationUnits) -> super::proto_cpp::CppProtos {
    let wanted: HashSet<String> = units.includes.values().flatten()
        .filter_map(|name| Some((name, name.strip_suffix(".pb.h")?)))
        .filter(|(name, _)| units.candidates(name).is_empty())
        .map(|(_, stem)| format!("{}.proto", stem.strip_suffix(".grpc").unwrap_or(stem))).collect();
    if wanted.is_empty() {
        return super::proto_cpp::CppProtos::default();
    }
    let files: Vec<&str> = units.includes.keys().map(String::as_str).collect();
    super::proto_cpp::CppProtos::new(&super::proto_types::Protos::load(&super::proto_types::roots(&files), &wanted))
}

/// the `cpp_local_v1` edges of unqualified sites after an `#include` whose closure
/// holds a header exporting a `using` (`namespace|name`) of the site's lookup namespace and name.
fn header_usings(
    graph: &CodeGraph,
    units: &mut Option<TranslationUnits>,
    demoted: &[(codegraph::EdgeId, NodeId, Value)],
) -> Vec<(codegraph::EdgeId, NodeId, Value)> {
    let mut exported: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (_, node) in graph.iter_nodes() {
        let Some(path) = unit_file(node) else { continue };
        let usings = node.properties.get_string_list_compat("cpp_exported_usings").unwrap_or_default();
        // `namespace|name|line` (`namespace|name` in graphs of a previous version)
        let parsed: Vec<(String, String)> = usings
            .iter()
            .filter_map(|u| {
                let mut parts = u.splitn(3, '|');
                Some((parts.next()?.to_owned(), parts.next()?.to_owned()))
            })
            .collect();
        if !parsed.is_empty() {
            exported.insert(path.to_owned(), parsed);
        }
    }
    if exported.is_empty() {
        return Vec::new();
    }
    // the `#include`s of each file with their line
    let mut lines: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        let (Ok(file), Ok(module), Some(line)) =
            (graph.get_node(edge.source_id), graph.get_node(edge.target_id), edge.properties.get_int("line"))
        else {
            continue;
        };
        if let (Some(path), Some(name)) = (unit_file(file), module.properties.get_string("name")) {
            lines.entry(path.to_owned()).or_default().push((name.to_owned(), line));
        }
    }
    let units = units.get_or_insert_with(|| TranslationUnits::new(graph));
    // per file: (line of the `#include`, the usings its closure exports)
    let mut reached: HashMap<String, Vec<(i64, Vec<(String, String)>)>> = HashMap::new();
    let mut out = Vec::new();
    for (edge_id, edge) in graph.iter_edges() {
        let p = &edge.properties;
        if edge.edge_type != EdgeType::Calls || p.get_string("resolver") != Some("cpp_local_v1") {
            continue;
        }
        let binding = p.get_string("binding").unwrap_or("");
        if binding.is_empty() || binding.contains("::") || demoted.iter().any(|(id, _, _)| *id == edge_id) {
            continue;
        }
        let Some(caller_file) = graph.get_node(edge.source_id).ok().and_then(|n| n.properties.get_string("path")) else {
            continue;
        };
        let includes = reached.entry(caller_file.to_owned()).or_insert_with(|| {
            let mut found = Vec::new();
            for (name, line) in lines.get(caller_file).into_iter().flatten() {
                let mut usings = Vec::new();
                for candidate in units.candidates(name) {
                    for file in units.closure(&candidate) {
                        usings.extend(exported.get(&file).into_iter().flatten().cloned());
                    }
                }
                if !usings.is_empty() {
                    found.push((*line, usings));
                }
            }
            found
        });
        let site_line = p.get_int("call_site_line").unwrap_or(0);
        // the lookup starts in the macro namespaces of the caller too
        let caller_prefix = graph
            .get_node(edge.source_id)
            .ok()
            .and_then(|n| n.properties.get_string(MACRO_NAMESPACE))
            .filter(|prefix| *prefix != "*")
            .unwrap_or("");
        let lookup = prefixed_namespace(caller_prefix, p.get_string("lookup_namespace").unwrap_or(""));
        // the namespace where the lookup found the target (`""`: global); a `using` of a
        // namespace outside it is hidden by the target's declaration
        let target = graph.get_node(edge.target_id).ok().and_then(|n| n.properties.get_string("name")).unwrap_or("");
        let target_namespace = target_namespace(target);
        let blocked = includes.iter().any(|(line, usings)| {
            *line < site_line
                && usings.iter().any(|(namespace, name)| {
                    within(&lookup, namespace) && within(namespace, target_namespace) && (name == "*" || name == binding)
                })
        });
        if blocked {
            out.push((edge_id, edge.source_id, demoted_site(p, "using_lookup")));
        }
    }
    out
}

#[path = "cpp_macro_functions.rs"]
pub(crate) mod macro_functions;
#[path = "cpp_template_id.rs"]
mod template_id;
#[path = "cpp_receiver_expr.rs"]
mod receiver_expr;
#[path = "cpp_instances.rs"]
mod instances;
#[path = "cpp_expressions.rs"]
mod expressions;
#[path = "cpp_template_instances.rs"]
mod template_instances;
#[path = "cpp_constants.rs"]
mod constants;

pub(super) fn resolve(graph: &mut CodeGraph) {
    // the last pass of the previous run is undone first
    template_id::restore(graph);
    // what the macros write is there for every pass
    macro_functions::materialize(graph);
    // the previous pass's cross-file calls go back to open sites first
    restore_cross_file_calls(graph);
    // before every pass comparing names across files
    requalify_macro_namespaces(graph);
    resolve_calls(graph);
    // out-of-line member definitions bound to their class and in-class declaration
    link_out_of_line(graph);
    // base classes declared in another visible file
    cross_file_bases(graph);
    // the `class_macro` classes the member passes may read
    prove_class_macros(graph);
    // free functions declared in a visible header and defined in another file
    cross_file_calls(graph);
    // `f<…>(…)` inside a template, to the one function template the lookup reaches
    template_id::resolve(graph);
}

const CROSS_FILE_CALL: &str = "cpp_cross_file_call_v1";
/// The caller's open-site properties before the pass bound some of them: `{"sites","calls","count"}`.
const CROSS_FILE_ORIGINAL: &str = "cpp_cross_file_original";
/// (`ambiguous_definition`: overloads of the file itself,: chosen by the types of the arguments)
/// (never `overload_set_unproven`: the site lost what is known of its arguments, and the other overload may be a hidden friend
/// this pass does not see)
const CROSS_FILE_REASONS: [&str; 7] =
    ["declaration_ambiguity", "missing_namespace_member", "missing_definition", "using_lookup", "definition_not_visible", "ambiguous_definition", "overloaded_template"];
/// a construction `T(…)` through the name of a class or of
/// an alias, a static member function `C::f(…)`
const TYPE_CALL: &str = "cpp_type_call_v1";
/// a constructor called without its name (`T x(…)`, `T{…}`, `: Base(…)`, `std::make_unique<T>(…)`)
const CONSTRUCTION: &str = "cpp_construction_v1";
/// The reasons of a site whose name lookup is complete for a type (never a name a local may shadow)
const TYPE_REASONS: [&str; 7] = [
    "missing_namespace_member", "missing_definition", "using_lookup", "unsupported_owner", "anonymous_namespace", "class_context",
    "inherited_member_unproven",
];
const OOL_FREE_CALL: &str = "cpp_ool_free_call_v1";
/// a free function called from a
/// member function defined in its class body
const INCLASS_CALL: &str = "cpp_inclass_call_v1";
/// an unqualified call of a member of the caller's class (or of one of its bases)
const MEMBER_CALL: &str = "cpp_member_call_v1";
/// `f->m(…)`, `f.m(…)`, `this->f->m(…)`, `this->m(…)` through a data member `f`
/// of the caller's class
const MEMBER_RECEIVER: &str = "cpp_member_receiver_v1";
/// a member call through a receiver expression the server types (`receiverExpr`)
const EXPR_RECEIVER: &str = "cpp_receiver_expression_v1";
/// the reasons the crate leaves on the sites of an in-class member definition whose
/// lookup it does not do (a qualified name or a member name, a class of an anonymous namespace, bases)
const INCLASS_REASONS: [&str; 4] = ["class_context", "anonymous_namespace", "inherited_member_unproven", "class_scope_unproven"];
/// the classes whose member names are complete for a member lookup `D::m` (the unqualified lookup from
/// inside a nested or local class is another matter)
/// (`convention_macro`, the body's only parse errors are calling-convention macros such as `WINAPI`)
const MEMBER_LOOKUPS: [&str; 4] = ["proven", "nested_class", "local_class", "convention_macro"];
/// set by the server on a `class_macro` class whose blanked macro forms
/// are, in the files visible from the class's file, macros of the required kind only
const CLASS_MACROS_PROVEN: &str = "cpp_class_macros_proven";

/// (+): the member names of the class are complete for a member lookup.
fn member_lookup(p: &codegraph::PropertyMap) -> bool {
    p.get_string("cpp_member_lookup")
        .is_some_and(|l| MEMBER_LOOKUPS.contains(&l) || (l == "class_macro" && p.get_bool(CLASS_MACROS_PROVEN) == Some(true)))
}

/// the macros of Qt's meta-object system written in a class body; they declare no member a
/// call of the repository's code can name other than `tr`, and the hidden `metaObject`,
/// `qt_metacast`, `qt_metacall`, `staticMetaObject` stay unknown names (looked up in the bases, outside the repository).
const QT_CLASS_MACROS: &[&str] = &[
    "Q_OBJECT", "Q_GADGET", "Q_GADGET_EXPORT", "Q_NAMESPACE", "Q_PROPERTY", "Q_ENUM", "Q_ENUMS", "Q_FLAG", "Q_FLAGS",
    "Q_INTERFACES", "Q_CLASSINFO", "Q_INVOKABLE", "Q_SIGNAL", "Q_SLOT", "Q_SIGNALS", "Q_SLOTS", "Q_EMIT", "Q_DISABLE_COPY",
    "Q_DISABLE_COPY_MOVE", "Q_DECLARE_PRIVATE", "Q_DECLARE_PUBLIC", "Q_PRIVATE_SLOT", "Q_REVISION", "Q_MOC_INCLUDE",
    "QML_ELEMENT", "QML_NAMED_ELEMENT", "QML_ANONYMOUS", "QML_SINGLETON", "QML_UNCREATABLE", "QML_VALUE_TYPE",
    "QML_INTERFACE", "QML_IMPLEMENTS_INTERFACES", "QML_ATTACHED", "QML_EXTENDED", "QML_FOREIGN", "QML_ADDED_IN_VERSION",
    "QML_STRUCTURED_VALUE",
];

/// `cpp_class_macros_proven` of every `class_macro` C++ class, recomputed on every pass
/// with the rule (each blanked name a macro of its kind, and of no other kind, in the files
/// visible from the class's file; a header no source reaches: the repository).
fn prove_class_macros(graph: &mut CodeGraph) {
    let classes: Vec<(NodeId, String, [Vec<String>; 2], Vec<String>)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::Class && n.properties.get_string("cpp_member_lookup") == Some("class_macro"))
        .filter_map(|(id, n)| {
            let p = &n.properties;
            let lists = [
                p.get_string_list_compat(MACRO_KINDS[0].0).unwrap_or_default(),
                p.get_string_list_compat(MACRO_KINDS[1].0).unwrap_or_default(),
            ];
            // what these write is known
            Some((id, p.get_string("path")?.to_owned(), lists, p.get_string_list_compat(macro_functions::WRITTEN).unwrap_or_default()))
        })
        .collect();
    if classes.is_empty() {
        return;
    }
    let mut defined: HashMap<String, Vec<HashSet<String>>> = HashMap::new();
    for (_, node) in graph.iter_nodes() {
        let p = &node.properties;
        let Some(path) = unit_file(node) else { continue };
        let lists = MACRO_KINDS
            .iter()
            .map(|(_, file_key)| *file_key)
            .chain(["cpp_other_macros"])
            .map(|key| p.get_string_list_compat(key).unwrap_or_default().into_iter().collect())
            .collect();
        defined.insert(path.to_owned(), lists);
    }
    let mut units = TranslationUnits::new(graph);
    for (id, path, lists, written) in classes {
        let visible = units.visible(&path);
        let files: Vec<&Vec<HashSet<String>>> = defined
            .iter()
            .filter(|(p, _)| visible.as_ref().is_none_or(|v| v.contains(*p)))
            .map(|(_, l)| l)
            .collect();
        let proven = lists.iter().any(|l| !l.is_empty())
            && lists.iter().enumerate().all(|(kind, names)| {
                names.iter().all(|name| {
                    // a Qt meta-object macro the files the class sees do not define at all
                    written.contains(name) || (QT_CLASS_MACROS.contains(&name.as_str()) && !files.iter().any(|l| l.iter().any(|set| set.contains(name))))
                        || (files.iter().any(|l| l[kind].contains(name))
                            && !files.iter().any(|l| l.iter().enumerate().any(|(k, set)| k != kind && set.contains(name))))
                })
            });
        let Ok(node) = graph.get_node(id) else { continue };
        if node.properties.get_bool(CLASS_MACROS_PROVEN) != Some(proven) {
            let props = node.properties.clone().with(CLASS_MACROS_PROVEN, proven);
            let _ = graph.update_node_properties(id, props);
        }
    }
}

/// (parameters, required parameters, variadic) of a C++ function, from its
/// `cpp_parameter_signature` and `cpp_default_arguments`; None without a signature.
/// The parameters of a `cpp_parameter_signature` as written, cut at the commas outside brackets.
fn written_parameters(signature: &str) -> Option<Vec<&str>> {
    let inner = signature.strip_prefix('(')?;
    let (mut depth, mut start, mut end, mut parameters) = (0i64, 0, inner.len(), Vec::new());
    for (at, c) in inner.char_indices() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                end = at;
                break;
            }
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parameters.push(&inner[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    let last = &inner[start..end];
    if !last.trim().is_empty() || !parameters.is_empty() {
        parameters.push(last);
    }
    Some(parameters)
}

pub(crate) fn arity(p: &codegraph::PropertyMap) -> Option<(usize, usize, bool)> {
    let parameters = written_parameters(p.get_string("cpp_parameter_signature")?)?;
    let variadic = parameters.iter().any(|x| x.trim().ends_with("..."));
    let total = parameters.iter().filter(|x| !x.trim().ends_with("...")).count();
    let defaults = usize::try_from(p.get_int("cpp_default_arguments").unwrap_or(0)).ok()?;
    Some((total, total.checked_sub(defaults)?, variadic))
}

/// A site (file, line, first line of the caller, class, scope) and the types its calls have at each depth.
type ChainTypes = (Option<(String, i64, i64, Option<NodeId>, String)>, HashMap<(usize, String), Option<(String, String)>>);

/// the C++ class structure the member passes read.
struct Members {
    /// by file, the variables macros declare in function bodies
    macro_locals: HashMap<String, Vec<macro_functions::Local>>,
    /// definition with an `auto` return type -> the type its `return` statements give
    auto_returns: HashMap<NodeId, (String, String)>,
    /// class -> its member functions (Contains)
    functions: HashMap<NodeId, Vec<NodeId>>,
    /// in-class member declaration -> its out-of-line definitions (`Implements`)
    definitions: HashMap<NodeId, Vec<NodeId>>,
    /// class -> its repository bases (`Extends`)
    extends: HashMap<NodeId, Vec<NodeId>>,
    /// C++ class definitions by name (template arguments aside): (class, file)
    classes: HashMap<String, Vec<(NodeId, String)>>,
    /// explicit specializations by `name<args>` (arguments without qualifiers): (class, file)
    specializations: HashMap<String, Vec<(NodeId, String)>>,
    /// CPP-08: the specializations of each class template: (class, file, (arguments as written, own template parameters))
    partial: HashMap<String, Vec<(NodeId, String, (String, Vec<String>))>>,
    /// the qualified name of each class
    class_names: HashMap<NodeId, String>,
    /// repository type aliases by qualified name: (aliased type as written, file)
    aliases: HashMap<String, Vec<(String, String)>>,
    /// free function definitions by qualified name: (file, written return type)
    returns: HashMap<String, Vec<(String, String)>>,
    /// data members of each class: (name, written type)
    member_fields: HashMap<NodeId, Vec<(String, String)>>,
    /// the nodes of the repository type aliases by qualified name: (node, file)
    alias_nodes: HashMap<String, Vec<(NodeId, String)>>,
    /// the free functions (declarations and definitions) by qualified name: (node, file)
    free_functions: HashMap<String, Vec<(NodeId, String)>>,
    /// the free function templates by name, prototypes included, with their files
    template_functions: HashMap<String, Vec<(NodeId, String)>>,
    /// the enumerators of the unscoped enumerations, by qualified name: the enumeration
    enumerators: HashMap<String, Vec<String>>,
    /// the nodes of the enumerations by qualified name, with their files
    enum_nodes: HashMap<String, Vec<(NodeId, String)>>,
    /// namespace-scope variables by qualified name: (written type, file)
    variables: HashMap<String, Vec<(String, String)>>,
    /// in-class member declarations without a linked definition while a definition with a body
    /// of the same qualified name exists (an out-of-line overload the link left out): never the target themselves
    unlinked: HashSet<NodeId>,
    /// the classes `protoc` generates from the `.proto` files the sources include
    proto: super::proto_cpp::CppProtos,
    /// the enumerations of the repository by qualified name; true: `enum class`
    enums: HashMap<String, bool>,
    /// the value categories of the arguments of the site at hand (`argumentValues`; `c`: a `const` lvalue)
    values: std::cell::RefCell<String>,
    /// the types of the calls of the last site's expressions (see [`Members::expression_type`])
    chain: std::cell::RefCell<ChainTypes>,
    /// the overloads the known arguments of the last site leave
    possible: std::cell::RefCell<Vec<NodeId>>,
    /// the class of the receiver of the last member site
    receiver: std::cell::Cell<Option<NodeId>>,
    /// function-like macros whose replacement is one call: name -> the function called
    macro_calls: HashMap<String, HashSet<String>>,
    /// the classes, aliases and operators as templates and specializations have them
    index: instances::Index,
    /// the functions defined outside the class they belong to
    member_definitions: HashSet<NodeId>,
    /// the class each member function is declared in
    owner_of: HashMap<NodeId, NodeId>,
}

impl Members {
    /// A definition written outside its class.
    fn is_member(&self, graph: &CodeGraph, id: NodeId) -> bool {
        graph.get_node(id).ok().and_then(|n| n.properties.get_string("qualified_name").or_else(|| n.properties.get_string("name")).map(plain_name))
            .is_some_and(|name| self.index_has_class(target_namespace(&name)))
    }

    fn index_has_class(&self, key: &str) -> bool {
        self.classes.contains_key(key) || self.partial.contains_key(key)
    }
}

/// `lib::Item` -> `Item` inside a type text (every `ident::` qualifier dropped), spaces dropped.
fn unqualified(t: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else if c == ':' && chars.get(i + 1) == Some(&':') {
            word.clear();
            i += 2;
            continue;
        } else {
            out.push_str(&word);
            word.clear();
            if !c.is_whitespace() {
                out.push(c);
            } else if out.chars().last().is_some_and(|l| l.is_ascii_alphanumeric() || l == '_')
                && chars.get(i + 1).is_some_and(|n| n.is_ascii_alphanumeric() || *n == '_')
            {
                out.push(' ');
            }
        }
        i += 1;
    }
    out.push_str(&word);
    out
}

/// a parameter or argument type for the overload comparison: `const`/`volatile`, top-level `&`/`&&`,
/// qualifiers and spaces dropped.
pub(crate) fn comparable(t: &str) -> String {
    let words: Vec<&str> = t.split_whitespace().filter(|w| !matches!(*w, "const" | "volatile" | "constexpr" | "constinit" | "static" | "inline" | "mutable")).collect();
    let mut joined = words.join(" ");
    for q in ["const", "volatile"] {
        joined = joined.replace(&format!("{q}*"), "*").replace(&format!("*{q}"), "*").replace(&format!("{q}&"), "&");
    }
    let mut t = unqualified(&joined);
    while t.ends_with('&') {
        t.pop();
    }
    t.trim().to_owned()
}

/// the parameter types of a `cpp_parameter_signature` (`(int,const D&)`), variadic `...` aside.
pub(crate) fn parameter_types(p: &codegraph::PropertyMap) -> Option<Vec<String>> {
    Some(written_parameter_types(p)?.iter().map(|x| comparable(x)).collect())
}

/// The parameter types of a `cpp_parameter_signature` as written, qualifiers included.
fn written_parameter_types(p: &codegraph::PropertyMap) -> Option<Vec<String>> {
    let parameters = written_parameters(p.get_string("cpp_parameter_signature")?)?;
    Some(parameters.into_iter().filter(|x| !x.trim().ends_with("...")).map(str::to_owned).collect())
}

/// an argument that is a value made there (`f(make())`) binds no parameter `T&`, `T&...` that is not `const`.
fn binds_values(p: &codegraph::PropertyMap, values: &str) -> bool {
    let Some(signature) = p.get_string("cpp_parameter_signature").and_then(|s| s.strip_prefix('(')) else { return true };
    let (mut depth, mut all) = (0i32, vec![String::new()]);
    for c in signature.chars() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' if depth == 0 => break,
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                all.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = all.last_mut() {
            last.push(c);
        }
    }
    values.chars().enumerate().all(|(i, value)| {
        let Some(param) = all.get(i).or_else(|| all.last().filter(|l| l.trim().ends_with("..."))) else { return true };
        let param = param.trim().trim_end_matches("...").trim_end();
        value != 'r' || !param.ends_with('&') || param.ends_with("&&") || param.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "const")
    })
}

/// Functions of the standard library that argument-dependent lookup finds for standard types.
const ARGUMENT_LOOKUP: &[&str] = &["swap", "size", "ssize", "begin", "end", "cbegin", "cend", "rbegin", "rend", "data", "empty", "get", "move", "forward", "visit",
    "format", "to_string", "advance", "distance", "next", "prev", "copy", "fill", "find", "sort", "count", "equal", "transform", "accumulate", "min", "max", "abs",
    "make_pair", "make_tuple", "tie", "apply", "hash_value", "to_chars", "from_chars", "getline", "exchange", "ref", "cref", "invoke", "bind"];

/// the name of an inline namespace that holds a version of a library (`v12`, `__1`, `__cxx11`, `_V2`,
/// `lts_20250127`): its members are named without it.
fn version_namespace(name: &str) -> bool {
    let digits = |rest: &str| rest.starts_with(|c: char| c.is_ascii_digit());
    !name.contains("::") && (name.strip_prefix('v').is_some_and(digits) || name.strip_prefix("_V").is_some_and(digits) || name.strip_prefix("lts_").is_some_and(digits)
        || name.strip_prefix("__").is_some_and(|rest| digits(rest) || rest == "cxx11"))
}

/// `m` of `e.m`, `p->m`, `e.m<T>`.
fn member_leaf(callee: &str) -> &str {
    let plain = callee.split('<').next().unwrap_or(callee);
    plain.rsplit(['.', '>']).next().unwrap_or(plain).trim()
}

/// A name the standard library gives a function: the common ones of `<algorithm>`, `<cmath>`, `<numeric>`, `<utility>` besides
/// [`ARGUMENT_LOOKUP`].
fn standard_function(name: &str) -> bool {
    ARGUMENT_LOOKUP.contains(&name) || name.ends_with("_if") || name.ends_with("_n") || name.ends_with("_copy") || name.ends_with("_cast")
        || matches!(name, "search" | "replace" | "remove" | "unique" | "reverse" | "rotate" | "shuffle" | "sample" | "partition" | "merge" | "includes" | "clamp"
            | "minmax" | "max_element" | "min_element" | "minmax_element" | "lower_bound" | "upper_bound" | "equal_range" | "binary_search" | "mismatch"
            | "generate" | "for_each" | "iota" | "reduce" | "inner_product" | "partial_sum" | "adjacent_difference" | "gcd" | "lcm" | "midpoint" | "lerp"
            | "sqrt" | "pow" | "exp" | "log" | "sin" | "cos" | "tan" | "floor" | "ceil" | "round" | "trunc" | "fabs" | "fmod" | "hypot" | "isnan" | "isinf"
            | "isfinite" | "signbit" | "terminate" | "print" | "println" | "stoi" | "stol" | "stoul" | "stod" | "hash" | "function" | "launder" | "async"
            | "remove" | "rename" | "exists" | "absolute" | "canonical" | "relative" | "status" | "equivalent" | "make_unique" | "make_shared" | "all_of"
            | "any_of" | "none_of" | "stable_sort" | "partial_sort" | "nth_element" | "is_sorted" | "real" | "imag" | "norm" | "arg" | "conj" | "polar")
}

const INTEGRAL: [&str; 11] = ["bool", "char", "short", "int", "long", "unsigned", "unsignedint", "unsignedlong", "unsignedlonglong", "longlong", "size_t"];

/// the namespaces (or class scopes) from `start` outwards, the global one last.
fn levels(start: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut level = start.to_owned();
    loop {
        out.push(level.clone());
        if level.is_empty() {
            return out;
        }
        level = level.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
    }
}

/// the return type written before the function name `leaf` in a signature (`static Derived* lib::make(int)` ->
/// `Derived*`), the name's qualifiers and storage specifiers dropped.
fn signature_return(signature: &str, leaf: &str) -> Option<String> {
    // an empty name (`ns::` with nothing after) would match everywhere and never advance
    if leaf.is_empty() {
        return None;
    }
    let bytes = signature.as_bytes();
    let mut from = 0;
    let position = loop {
        let at = from + signature[from..].find(leaf)?;
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let after = signature[at + leaf.len()..].trim_start();
        if before.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == b'_')) && after.starts_with('(') {
            break at;
        }
        from = at + leaf.len();
    };
    let mut prefix = signature[..position].trim_end().to_owned();
    // `lib::` / `a::b::` qualifiers of the name
    while prefix.ends_with("::") {
        prefix.truncate(prefix.len() - 2);
        let cut = prefix.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
        prefix.truncate(cut);
        prefix = prefix.trim_end().to_owned();
    }
    // `[[nodiscard]]` and other attributes are not part of the type
    while let Some(start) = prefix.find("[[") {
        let Some(end) = prefix[start..].find("]]") else { break };
        prefix.replace_range(start..start + end + 2, " ");
    }
    // (`GTEST_API_ T f();`: the export macro of a declaration)
    let export = |w: &str| w.len() > 3 && w.contains('_') && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    let many = prefix.split_whitespace().count() > 1;
    let words: Vec<&str> = prefix
        .split_whitespace()
        .filter(|w| !(many && export(w)))
        .filter(|w| {
            !matches!(*w, "static" | "inline" | "extern" | "constexpr" | "consteval" | "virtual" | "explicit" | "friend" | "Q_INVOKABLE" | "Q_REQUIRED_RESULT" | "Q_SCRIPTABLE")
                && !w.starts_with("Q_DECL_")
        })
        .collect();
    let ret = words.join(" ");
    (!ret.is_empty()).then_some(ret)
}

/// the aliased type of a `Type` alias signature (`using A = T;`, `typedef T A;`).
fn alias_target(signature: &str, leaf: &str) -> Option<String> {
    let s = signature.trim().trim_end_matches(';').trim();
    if let Some(rest) = s.strip_prefix("using ") {
        return Some(rest.split_once('=')?.1.trim().to_owned());
    }
    let rest = s.strip_prefix("typedef ")?.trim();
    // `typedef R (*F)(int);`
    if let Some((result, arguments)) = rest.split_once(&format!("(*{leaf})(")) {
        return Some(format!("{}(*)({arguments}", result.trim()));
    }
    Some(rest.strip_suffix(leaf)?.trim().to_owned())
}

/// the one function the name gives cannot take the arguments (`memberReason`): no later pass links it.
pub(crate) const ARGUMENTS_REFUSED: &str = "arguments_refused";

/// a parameter of a class template and the type given for it, as compared.
type Given = (String, (String, Option<NodeId>));

// Unknown is deliberately distinct from a mutable object.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ObjectCv {
    Plain,
    Const,
    Unknown,
    Unsupported,
}

impl ObjectCv {
    fn from_mode(mode: Option<&str>) -> Self {
        match mode {
            Some("const") => Self::Const,
            Some("plain" | "") => Self::Plain,
            Some("volatile") => Self::Unsupported,
            _ => Self::Unknown,
        }
    }

    fn caller(p: &codegraph::PropertyMap) -> Self {
        let suffix = p.get_string("cpp_parameter_signature")
            .and_then(|sig| sig.rsplit_once(')')).map(|(_, tail)| tail);
        match suffix {
            Some(s) if s.contains("volatile") => Self::Unsupported,
            Some("const&" | "const&&") => Self::Const,
            Some("&" | "&&") => Self::Plain,
            _ => Self::from_mode(suffix),
        }
    }

    fn field(p: &codegraph::PropertyMap, name: &str, caller: Self) -> Self {
        let Some(fields) = p.get_string_list_compat("cpp_field_cv") else { return Self::Unknown };
        let mode = fields.iter().filter_map(|s| s.split_once('|'))
            .find_map(|(key, value)| (key == name).then_some(value));
        if mode == Some("inherit") { caller } else { Self::from_mode(mode) }
    }
}


impl Members {
    /// The class declaring `name` for the member lookup `class::name`: `class` when its names list it, else the one
    /// base (transitively) that does. Err when a class on the way is not proven (template, macro forms, `using` in the
    /// body) or a base is not exactly one repository class, or two bases declare it.
    fn declaring(&self, graph: &CodeGraph, class: NodeId, name: &str, depth: usize) -> Result<Option<NodeId>, ()> {
        self.declaring_in(graph, class, name, depth, false)
    }

    /// `template` admits a class template at the top (its own members only: no bases).
    fn declaring_in(&self, graph: &CodeGraph, class: NodeId, name: &str, depth: usize, template: bool) -> Result<Option<NodeId>, ()> {
        let node = graph.get_node(class).map_err(|_| ())?;
        let p = &node.properties;
        let lookup = p.get_string("cpp_member_lookup");
        if template && depth == 0 && lookup == Some("template_class") {
            // a member the template itself declares hides those of its bases
            if p.get_int("cpp_base_count") != Some(0) && !p.get_string_list_compat("cpp_member_names").is_some_and(|all| all.iter().any(|n| n == name)) {
                return Err(());
            }
            return Ok(p.get_string_list_compat("cpp_member_names").ok_or(())?.iter().any(|n| n == name).then_some(class));
        }
        // a member the class itself declares hides those of its bases, also when the body holds something the
        // lookup cannot follow (a using-declaration, an error): only the absence of a name proves nothing there
        if depth == 0 && lookup == Some("class_scope_unproven")
            && !p.get_string_list_compat("cpp_member_usings").is_some_and(|all| all.iter().any(|u| u.rsplit("::").next().unwrap_or(u).trim() == name))
            && p.get_string_list_compat("cpp_member_names").is_some_and(|all| all.iter().any(|n| n == name)) {
            return Ok(Some(class));
        }
        if depth > 32 || !member_lookup(p) {
            return Err(());
        }
        if p.get_string_list_compat("cpp_member_names").ok_or(())?.iter().any(|n| n == name) {
            return Ok(Some(class));
        }
        let mut bases = self.extends.get(&class).cloned().unwrap_or_default();
        bases.sort_unstable();
        bases.dedup();
        if bases.len() as i64 != p.get_int("cpp_base_count").ok_or(())? {
            return Err(());
        }
        let mut found = Vec::new();
        for base in bases {
            if let Some(declaring) = self.declaring(graph, base, name, depth + 1)? {
                found.push(declaring);
            }
        }
        found.sort_unstable();
        found.dedup();
        match found[..] {
            [] => Ok(None),
            [one] => Ok(Some(one)),
            _ => Err(()),
        }
    }

    /// The member function `class::name` a call with `arguments` arguments binds: the one member function
    /// of that name of the declaring class accepting that many arguments (its out-of-line definition when it has
    /// exactly one); None for a member that is not a function or an unknown arity. same-arity overloads chosen by the argument types (resolved by `argument`), a
    /// class template admitted (`template`); Err(`overload_ambiguous`) when the types leave no single best.
    fn typed_target(
        &self,
        graph: &CodeGraph,
        class: NodeId,
        name: &str,
        arguments: Option<usize>,
        types: Option<&[Option<(String, Option<NodeId>)>]>,
        template: bool,
        object: ObjectCv,
    ) -> Result<Option<NodeId>, &'static str> {
        self.typed_target_of(graph, class, name, arguments, types, template, object, None, &[])
    }

    /// [`Self::typed_target`] on an object whose value category is known: true, an lvalue.
    #[allow(clippy::too_many_arguments)]
    fn typed_target_of(
        &self,
        graph: &CodeGraph,
        class: NodeId,
        name: &str,
        arguments: Option<usize>,
        types: Option<&[Option<(String, Option<NodeId>)>]>,
        template: bool,
        object: ObjectCv,
        lvalue: Option<bool>,
        given: &[Given],
    ) -> Result<Option<NodeId>, &'static str> {
        let Some(arguments) = arguments else { return Ok(None) };
        let Some(declaring) = self.declaring_in(graph, class, name, 0, template).ok().flatten() else { return Ok(None) };
        self.choose(graph, declaring, name, arguments, types, object, lvalue, given)
    }

    #[allow(clippy::too_many_arguments)]
    fn choose(
        &self,
        graph: &CodeGraph,
        declaring: NodeId,
        name: &str,
        arguments: usize,
        types: Option<&[Option<(String, Option<NodeId>)>]>,
        object: ObjectCv,
        lvalue: Option<bool>,
        given: &[Given],
    ) -> Result<Option<NodeId>, &'static str> {
        let Some(found) = self.arity_candidates(graph, declaring, name, arguments) else { return Ok(None) };
        if found.is_empty() { return Ok(None); }
        if object == ObjectCv::Unsupported { return Err("unsupported_receiver_cv"); }
        let mut viable = Vec::new();
        let mut has_plain = false;
        let mut has_const = false;
        let mut has_static = false;
        // the ref-qualifiers met: `&`, `&&`
        let (mut on_lvalue, mut on_rvalue) = (false, false);
        for id in found {
            let node = graph.get_node(id).map_err(|_| "overload_ambiguous")?;
            let props = &node.properties;
            let is_static = props.get_string("signature").is_some_and(|s| {
                s.split('(').next().unwrap_or("").split_whitespace().any(|w| w == "static")
            });
            let tail = props.get_string("cpp_parameter_signature")
                .and_then(|s| s.rsplit_once(')')).map(|(_, tail)| tail);
            if is_static {
                has_static = true;
                viable.push((id, 0));
                continue;
            }
            // Ref-qualified and volatile overloads need additional expression facts.
            match tail {
                Some("const") => {
                    has_const = true;
                    viable.push((id, u8::from(object == ObjectCv::Plain)));
                }
                Some("") => {
                    has_plain = true;
                    if object != ObjectCv::Const { viable.push((id, 0)); }
                }
                // (`&` takes an lvalue, `const&` anything, `&&` an rvalue, better than `const&`)
                Some("&") => {
                    (has_plain, on_lvalue) = (true, true);
                    if object != ObjectCv::Const && lvalue != Some(false) { viable.push((id, 0)); }
                }
                Some("const&") => {
                    (has_const, on_lvalue) = (true, true);
                    viable.push((id, u8::from(object == ObjectCv::Plain) + 2 * u8::from(lvalue == Some(false))));
                }
                Some("&&") => {
                    (has_plain, on_rvalue) = (true, true);
                    if object != ObjectCv::Const && lvalue != Some(true) { viable.push((id, 0)); }
                }
                Some("const&&") => {
                    (has_const, on_rvalue) = (true, true);
                    if lvalue != Some(true) { viable.push((id, u8::from(object == ObjectCv::Plain))); }
                }
                _ => return Err("unsupported_member_qualifiers"),
            }
        }
        if on_lvalue && on_rvalue && lvalue.is_none() {
            return Err("overload_ambiguous");
        }
        if has_const && has_plain && object == ObjectCv::Unknown {
            return Err("overload_ambiguous");
        }
        if viable.is_empty() { return Err("const_conflict"); }
        // A static member has no implicit object conversion to compare.
        if has_static {
            for (_, rank) in &mut viable { *rank = 0; }
        }
        let member = match viable[..] {
            [(one, _)] => one,
            _ => {
                // overloads that differ in their cv alone are decided by the object
                let lists: Vec<Option<Vec<String>>> = viable.iter()
                    .map(|(id, _)| graph.get_node(*id).ok().and_then(|n| parameter_types(&n.properties))).collect();
                let least = viable.iter().map(|(_, rank)| *rank).min().unwrap_or(0);
                let best: Vec<NodeId> = viable.iter().filter(|(_, rank)| *rank == least).map(|(id, _)| *id).collect();
                if let ([one], true) = (&best[..], lists[0].is_some() && lists.iter().all(|l| *l == lists[0])) {
                    *one
                } else {
                    let types = if arguments == 0 { &[][..] } else {
                        types.filter(|t| t.len() == arguments).ok_or("overload_ambiguous")?
                    };
                    self.best_overload(graph, &viable, types, given)?
                }
            }
        };
        match self.definitions.get(&member).map(Vec::as_slice) {
            Some([definition]) => Ok(Some(*definition)),
            None | Some([]) if self.unlinked.contains(&member) => Err("ambiguous_definition"),
            None | Some([]) => Ok(Some(member)),
            _ => Err("ambiguous_definition"),
        }
    }


    /// the conversion rank of an argument of type `arg` (class `arg_class`) to a parameter `param`: 0 exact, 1
    /// promotion, 2 standard conversion (arithmetic, `nullptr` to a pointer, derived to a repository base); None when
    /// not convertible as far as the graph shows.
    fn rank(&self, arg: &str, arg_class: Option<NodeId>, param: &str, param_class: Option<NodeId>) -> Option<u8> {
        // (two classes of one name in different namespaces: the parameter's may be brought by a using of its own file, so a worse match,
        // not another type)
        let apart = arg_class.is_some() && param_class.is_some() && arg_class != param_class;
        if arg == param {
            return Some(u8::from(apart));
        }
        // an array binds a reference to an array, becomes a pointer or a span
        if let Some(element) = arg.strip_suffix("[]") {
            if param.contains("(&") && param.ends_with(']') {
                return Some(0);
            }
            if param.strip_prefix("span<").and_then(|r| r.strip_suffix('>')).is_some_and(|e| e.trim_start_matches("const").trim() == element) {
                return Some(3);
            }
            return self.rank(&format!("{element}*"), arg_class, param, param_class);
        }
        let flat = |t: &str| t.replace(' ', "");
        let (a, p) = (flat(arg), flat(param));
        if a == p {
            return Some(u8::from(apart));
        }
        // a generated enumeration is an integer; a generated class converts to nothing
        if let Some(name) = a.strip_prefix('@') {
            // (an enumeration written with the name a using brings: the name both sides write)
            if !p.starts_with('@') && !p.contains("::") && param_class.is_none() && self.enums.contains_key(name) && name.rsplit("::").next() == Some(p.as_str()) {
                return Some(0);
            }
            return ((self.proto.is_enum(name) || self.enums.get(name) == Some(&false)) && matches!(p.as_str(), "int" | "int32_t" | "bool" | "long" | "int64_t" | "double")).then_some(2);
        }
        if p.starts_with('@') && !matches!(a.as_str(), "std::nullptr_t" | "nullptr_t") {
            return None;
        }
        if (matches!(a.as_str(), "bool" | "char" | "short" | "signedchar" | "unsignedchar" | "unsignedshort") && p == "int")
            || (a == "float" && p == "double")
        {
            return Some(1);
        }
        // the fixed-width integer types are integral too
        let arithmetic = |t: &str| {
            INTEGRAL.contains(&t)
                || matches!(t, "float" | "double" | "longdouble")
                || matches!(t, "int8_t" | "int16_t" | "int32_t" | "int64_t" | "uint8_t" | "uint16_t" | "uint32_t" | "uint64_t"
                    | "intptr_t" | "uintptr_t" | "ptrdiff_t" | "qint64" | "quint64" | "qint32" | "quint32")
        };
        // a string to a string or a string view (a user-defined conversion)
        let string = |t: &str| matches!(t, "string" | "string_view" | "char*");
        if string(&a) && matches!(p.as_str(), "string" | "string_view") && !(a == "string_view" && p == "string") {
            return Some(3);
        }
        if arithmetic(&a) && arithmetic(&p) {
            return Some(2);
        }
        if matches!(a.as_str(), "wchar_t*" | "wstring") && matches!(p.as_str(), "wstring" | "wstring_view") && !(a == "wstring_view" && p == "wstring") {
            return Some(3);
        }
        if string(&a) && p == "path" && param_class.is_none() {
            return Some(3);
        }
        // a contiguous container to a span of its elements, a value to an optional of it, a unique pointer to
        // a shared one (user-defined conversions of the standard library)
        let within = |t: &'_ str, names: &[&str]| -> Option<String> {
            let (base, rest) = t.split_once('<')?;
            names.contains(&base).then(|| rest.strip_suffix('>').map(|r| r.split(',').next().unwrap_or(r)).map(|r| r.strip_prefix("const").unwrap_or(r).to_owned())).flatten()
        };
        if let Some(element) = within(&p, &["span"]) {
            if within(&a, &["vector", "array", "span"]).as_deref() == Some(element.as_str()) {
                return Some(3);
            }
        }
        if within(&p, &["optional"]).as_deref() == Some(a.as_str()) {
            return Some(3);
        }
        if let (Some(from), Some(to)) = (within(&a, &["unique_ptr"]), within(&p, &["shared_ptr"])) {
            if from == to {
                return Some(3);
            }
        }
        // CPP-07: a pointer converts to `bool`, a standard conversion
        if a.ends_with('*') && p == "bool" {
            return Some(2);
        }
        // (any object pointer to `void*`)
        if a.ends_with('*') && p == "void*" {
            return Some(2);
        }
        if a == "std::nullptr_t" || a == "nullptr_t" {
            return p.ends_with('*').then_some(2);
        }
        let pointer = a.ends_with('*') == p.ends_with('*');
        // (`Box<Item>` for a parameter `const Box&` written in the template itself)
        if pointer && arg_class.is_some() && arg_class == param_class && !p.contains('<') {
            return Some(0);
        }
        if let (true, Some(derived), Some(base)) = (pointer, arg_class, param_class) {
            let mut pending = vec![derived];
            let mut seen = HashSet::new();
            while let Some(c) = pending.pop() {
                if !seen.insert(c) || seen.len() > 64 {
                    continue;
                }
                if c == base && c != derived {
                    return Some(2);
                }
                pending.extend(self.extends.get(&c).cloned().unwrap_or_default());
            }
        }
        None
    }

    /// among members some of which are templates: a parameter `T`, `const T&`, `T...` takes any
    /// argument exactly; the best one for every argument, a function that is no template before one as good, then the template that
    /// writes more of its parameters without its own.
    fn best_with_templates(&self, graph: &CodeGraph, candidates: &[(NodeId, u8)], types: &[Option<(String, Option<NodeId>)>]) -> Option<NodeId> {
        // (`ranks`: the best and the worst conversion each argument may need; 5: perhaps none)
        struct Found { id: NodeId, template: bool, ranks: Vec<(u8, u8)>, written: usize }
        let mut found: Vec<Found> = Vec::new();
        for (id, object) in candidates {
            let p = &graph.get_node(*id).ok()?.properties;
            if !binds_values(p, &self.values.borrow()) {
                continue;
            }
            let scope = target_namespace(&plain_name(p.get_string("qualified_name").or_else(|| p.get_string("name")).unwrap_or(""))).to_owned();
            let template = p.get_string("cpp_template_signature");
            let mut params = match template {
                Some(signature) => template_parameters_of(signature)?,
                None => written_parameter_types(p)?,
            };
            let pack = params.pop_if(|last| last.trim().ends_with("...")).map(|last| last.trim().trim_end_matches("...").trim_end_matches('&').to_owned());
            let (mut ranks, mut written, mut fits) = (vec![(*object, *object)], 0usize, true);
            for (i, arg) in types.iter().enumerate() {
                let Some(param) = params.get(i).or(pack.as_ref()) else { return None };
                let bare = param.trim().trim_start_matches("const ").trim_end_matches('&').trim();
                if bare.starts_with('#') && bare[1..].chars().all(|c| c.is_ascii_digit()) {
                    ranks.push((0, 0));
                    continue;
                }
                written += usize::from(!param.contains('#'));
                let Some((arg, class)) = arg else {
                    ranks.push((0, 5));
                    continue;
                };
                if param.contains('#') {
                    // (`X<T>`: of the same template, or of another)
                    let leaf = |t: &str| t.trim_end_matches(['*', ' ']).split('<').next().unwrap_or("").rsplit("::").next().unwrap_or("").trim().to_owned();
                    if leaf(bare) == leaf(arg) && arg.contains('<') {
                        ranks.push((0, 5));
                    } else if super::cpp_library::settled(arg) && !arg.contains('<') && class.is_none() && !bare.starts_with('#') {
                        fits = false;
                        break;
                    } else {
                        ranks.push((0, 5));
                    }
                    continue;
                }
                let (shown, to) = self.parameter(param, &scope);
                match self.rank(arg, *class, &shown, to) {
                    Some(rank) => ranks.push((rank, rank)),
                    None if self.incompatible(graph, arg, *class, &shown, to) => {
                        fits = false;
                        break;
                    }
                    // (a conversion the graph does not see, never the type itself when both are known)
                    None => {
                        let settled = super::cpp_library::settled;
                        let converts = class.is_some() && (to.is_some() || settled(&shown)) || settled(arg) && to.is_some();
                        ranks.push((if converts { 3 } else { 0 }, 5));
                    }
                }
            }
            if fits {
                found.push(Found { id: *id, template: template.is_some(), ranks, written });
            }
        }
        if let [one] = &found[..] {
            return Some(one.id);
        }
        // better than another: for no argument worse at the worst, and for one better for sure, or as good and preferred by the language
        let beats = |x: &Found, o: &Found| {
            let never_worse = x.ranks.iter().zip(&o.ranks).all(|(a, b)| a.1 <= b.0);
            let better = x.ranks.iter().zip(&o.ranks).any(|(a, b)| a.1 < b.0);
            never_worse && (better || !x.template && o.template || x.template && o.template && x.written > o.written && x.ranks.iter().zip(&o.ranks).all(|(a, b)| a == b))
        };
        let best: Vec<NodeId> = found.iter().filter(|x| x.ranks.iter().all(|r| r.1 < 5) && found.iter().all(|o| o.id == x.id || beats(x, o))).map(|x| x.id).collect();
        match best[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// The parameter type `written` of a function of `scope` as compared with the types of arguments, and the class it names; an alias of
    /// the repository stands for its type.
    fn parameter(&self, written: &str, scope: &str) -> (String, Option<NodeId>) {
        self.parameter_at(written, scope, 0)
    }

    fn parameter_at(&self, written: &str, scope: &str, depth: usize) -> (String, Option<NodeId>) {
        if written.starts_with('@') {
            return (written.to_owned(), None);
        }
        let shown = comparable(written);
        let whole = receiver_expr::normalized(written);
        if whole.starts_with("std::") {
            return (shown, None);
        }
        // (`b::Item`, not the `Item` nearest to the function)
        let class = self.class_by_name(whole.trim_end_matches(['*', ' ']).trim_start_matches("::"), scope)
            .or_else(|| self.class_by_name(shown.trim_end_matches('*'), scope));
        if class.is_some() {
            return (shown, class);
        }
        let bare = whole.trim_end_matches(['*', ' ']);
        if let Some(generated) = self.generated_text(bare, &whole, scope, None) {
            return (generated, None);
        }
        if !bare.contains('<') && !whole.ends_with('*') {
            for level in levels(scope) {
                let key = if level.is_empty() { bare.trim_start_matches("::").to_owned() } else { format!("{level}::{bare}") };
                let Some(found) = self.aliases.get(&key) else { continue };
                if found.iter().all(|a| a.0 == found[0].0) && !found[0].0.contains("decltype") && !found[0].0.contains("typename") {
                    let target = comparable(&found[0].0);
                    let class = self.class_by_name(target.trim_end_matches('*'), &level);
                    // (`using Bitboard = u64;`, `using u64 = std::uint64_t;`)
                    if class.is_none() && !super::cpp_library::settled(&target) && depth < 4 && !target.contains(['<', '*']) && target != shown {
                        let (deeper, _) = self.parameter_at(&target, &level, depth + 1);
                        if super::cpp_library::settled(&deeper) {
                            return (deeper, None);
                        }
                    }
                    // (an alias of a type of which nothing is known stays the name both sides write)
                    if class.is_some() || super::cpp_library::settled(&target) {
                        return (if class.is_some() { shown } else { target }, class);
                    }
                }
                break;
            }
        }
        (shown, None)
    }

    /// the one candidate at least as good as every other for each argument and better for one.
    fn best_overload(
        &self,
        graph: &CodeGraph,
        candidates: &[(NodeId, u8)],
        types: &[Option<(String, Option<NodeId>)>],
        given: &[Given],
    ) -> Result<NodeId, &'static str> {
        if given.is_empty() && candidates.iter().any(|(id, _)| graph.get_node(*id).is_ok_and(|n| n.properties.contains_key("cpp_template_signature"))) {
            return self.best_with_templates(graph, candidates, types).ok_or("overload_ambiguous");
        }
        // with an argument of unknown type, the one overload no known argument excludes; an unknown
        // argument decides nothing where every overload takes the same type
        let mut alike = vec![false; types.len()];
        if types.iter().any(Option::is_none) {
            let mut all: Vec<(NodeId, Vec<String>, String)> = Vec::new();
            for (candidate, _) in candidates {
                let p = &graph.get_node(*candidate).map_err(|_| "overload_ambiguous")?.properties;
                if p.get_string("cpp_template_signature").is_some() || !given.is_empty() {
                    return Err("overload_ambiguous");
                }
                let scope = target_namespace(&plain_name(p.get_string("qualified_name").or_else(|| p.get_string("name")).unwrap_or(""))).to_owned();
                all.push((*candidate, written_parameter_types(p).ok_or("overload_ambiguous")?, scope));
            }
            for (i, arg) in types.iter().enumerate().filter(|(_, arg)| arg.is_none()) {
                debug_assert!(arg.is_none());
                alike[i] = all.iter().all(|(_, whole, _)| whole.get(i).is_some() && whole.get(i) == all[0].1.get(i));
            }
            if types.iter().zip(&alike).any(|(arg, same)| arg.is_none() && !same) {
                let left: Vec<NodeId> = all.iter().filter(|(_, whole, scope)| !types.iter().zip(whole).any(|(arg, param)| arg.as_ref().is_some_and(|(arg, class)| {
                    let (param, param_class) = self.parameter(param, scope);
                    self.incompatible(graph, arg, *class, &param, param_class)
                }))).map(|(id, ..)| *id).collect();
                return match left[..] {
                    [one] => Ok(one),
                    _ => Err("overload_ambiguous"),
                };
            }
        }
        let mut viable: Vec<(NodeId, Vec<u8>)> = Vec::new();
        for (candidate, object_rank) in candidates {
            let node = graph.get_node(*candidate).map_err(|_| "overload_ambiguous")?;
            let whole = written_parameter_types(&node.properties).ok_or("overload_ambiguous")?;
            let scope = target_namespace(&plain_name(node.properties.get_string("qualified_name").or_else(|| node.properties.get_string("name")).unwrap_or(""))).to_owned();
            if node.properties.get_string("cpp_template_signature").is_some() {
                return Err("overload_ambiguous");
            }
            let mut ranks = vec![*object_rank];
            let mut ok = true;
            for (i, arg) in types.iter().enumerate() {
                if alike[i] {
                    ranks.push(0);
                    continue;
                }
                let Some((arg, arg_class)) = arg else { return Err("overload_ambiguous") };
                let Some(whole_param) = whole.get(i) else {
                    ranks.push(3);
                    continue;
                };
                // `T` of `Box<Item>` is `Item`
                let bare = receiver_expr::normalized(whole_param);
                if let Some((_, (shown, class))) = given.iter().find(|(name, _)| *name == bare.trim_end_matches(['*', ' '])) {
                    let shown = format!("{shown}{}", "*".repeat(bare.matches('*').count()));
                    match self.rank(arg, *arg_class, &shown, *class) {
                        Some(r) => ranks.push(r),
                        None => {
                            ok = false;
                            break;
                        }
                    }
                    continue;
                }
                let (param, param_class) = self.parameter(whole_param, &scope);
                match self.rank(arg, *arg_class, &param, param_class) {
                    Some(r) => ranks.push(r),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                viable.push((*candidate, ranks));
            }
        }
        let better = |x: &[u8], y: &[u8]| x.iter().zip(y).all(|(a, b)| a <= b) && x.iter().zip(y).any(|(a, b)| a < b);
        let best: Vec<NodeId> = viable
            .iter()
            .filter(|(id, r)| viable.iter().all(|(other, o)| other == id || better(r, o)))
            .map(|(id, _)| *id)
            .collect();
        match best[..] {
            [one] => Ok(one),
            _ => self.by_value_category(graph, &undominated(&viable)).ok_or("overload_ambiguous"),
        }
    }

    /// among overloads that take the arguments equally well, the one whose references bind them best: `T&&`
    /// takes no lvalue, and an rvalue rather than `const T&`.
    fn by_value_category(&self, graph: &CodeGraph, viable: &[(NodeId, Vec<u8>)]) -> Option<NodeId> {
        let values: Vec<char> = self.values.borrow().chars().collect();
        let first = &viable.first()?.1;
        if values.is_empty() || !viable.iter().all(|(_, ranks)| ranks == first) {
            return None;
        }
        let mut left: Vec<(NodeId, u32)> = Vec::new();
        for (id, _) in viable {
            let p = &graph.get_node(*id).ok()?.properties;
            let params = written_parameter_types(p)?;
            let own = p.get_string_list_compat("cpp_template_types").unwrap_or_default();
            let (mut takes, mut worse) = (true, 0);
            for (param, value) in params.iter().zip(&values) {
                let param = param.trim();
                let bare = param.trim_end_matches('&').trim_end();
                // `T&&` of the function's own `T` takes anything, a `const` lvalue less well than `const T&`
                let forwarding = param.ends_with("&&") && own.iter().any(|t| t == bare);
                let reference = param.ends_with('&');
                let constant = param.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|w| w == "const");
                match (value, param.ends_with("&&")) {
                    ('?', _) if reference => return None,
                    ('c', _) if forwarding => worse += 1,
                    (_, _) if forwarding => {}
                    ('l' | 'c', true) => takes = false,
                    ('r', false) if reference && !constant => takes = false,
                    ('c', false) if reference && !constant => takes = false,
                    ('l' | 'r', false) if reference && constant => worse += 1,
                    _ => {}
                }
            }
            if takes {
                left.push((*id, worse));
            }
        }
        let least = left.iter().map(|(_, w)| *w).min()?;
        let best: Vec<NodeId> = left.iter().filter(|(_, w)| *w == least).map(|(id, _)| *id).collect();
        let [one] = best[..] else { return None };
        Some(one)
    }

    /// the namespace of `class` and the names its repository classes declare, when each of its bases is
    /// a repository class or a library class known not to have `name`.
    fn library_based_scope(&self, graph: &CodeGraph, class: NodeId, name: &str) -> Option<(String, HashSet<String>)> {
        let mut names = HashSet::new();
        let (mut pending, mut seen) = (vec![class], HashSet::new());
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let p = &graph.get_node(id).ok()?.properties;
            let class_space = target_namespace(&plain_name(p.get_string("name")?)).to_owned();
            // (nested and local classes also look in what encloses them, a template in what it is given)
            if !(matches!(p.get_string("cpp_member_lookup"), Some("proven" | "convention_macro"))
                || p.get_string("cpp_member_lookup") == Some("class_macro") && p.get_bool(CLASS_MACROS_PROVEN) == Some(true))
            {
                return None;
            }
            names.extend(p.get_string_list_compat("cpp_member_names")?);
            let bases = self.extends.get(&id).cloned().unwrap_or_default();
            let foreign = p.get_string_list_compat("cpp_unresolved_bases").unwrap_or_default();
            let outside: Vec<String> = foreign.into_iter().filter(|b| {
                let library = b.trim_start_matches("::");
                library.starts_with("std::") || library.starts_with('Q') && !library.contains("::") || self.generated(b, &class_space, None).is_some()
            }).collect();
            if bases.len() + outside.len() != usize::try_from(p.get_int("cpp_base_count")?).ok()?
                || outside.iter().any(|b| match self.generated(b, &class_space, None) {
                    Some(class) => self.proto.has(&class, name),
                    None => super::type_flow::foreign_member(b, name),
                })
            {
                return None;
            }
            pending.extend(bases);
        }
        let own = plain_name(graph.get_node(class).ok()?.properties.get_string("name")?);
        Some((target_namespace(&own).to_owned(), names))
    }

    /// a class named `bare` (unqualified match on the last component) seen from `scope` outwards, unique.
    fn class_by_name(&self, bare: &str, scope: &str) -> Option<NodeId> {
        for level in levels(scope) {
            let key = if level.is_empty() { bare.to_owned() } else { format!("{level}::{bare}") };
            if let Some(found) = self.classes.get(&key) {
                let mut ids: Vec<NodeId> = found.iter().map(|(id, _)| *id).collect();
                ids.sort_unstable();
                ids.dedup();
                return (ids.len() == 1).then(|| ids[0]);
            }
        }
        None
    }

    /// The member functions `name` of `declaring` accepting `arguments` arguments (None: a candidate without arity).
    fn arity_candidates(&self, graph: &CodeGraph, declaring: NodeId, name: &str, arguments: usize) -> Option<Vec<NodeId>> {
        // the injected class name: a constructor call, never a member call
        let class_name = plain_name(graph.get_node(declaring).ok()?.properties.get_string("name")?);
        if class_name.rsplit("::").next() == Some(name) {
            return Some(Vec::new());
        }
        let candidates: Vec<NodeId> = self
            .functions
            .get(&declaring)
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| {
                graph.get_node(*id).is_ok_and(|m| {
                    m.properties.get_bool("is_synthetic") != Some(true)
                        && m.properties.get_string("name").map(plain_name).as_deref() == Some(name)
                })
            })
            .collect();
        let mut accepting = Vec::new();
        for candidate in candidates {
            let (total, required, variadic) = arity(&graph.get_node(candidate).ok()?.properties)?;
            if required <= arguments && (arguments <= total || variadic) {
                accepting.push(candidate);
            }
        }
        Some(accepting)
    }

    /// the repository class a type `written` in the body of `class` names: from
    /// the class's own scope outwards through its qualified name, first level with a class definition visible to the
    /// site's files decides (exactly one); None when a known base of the class declares the name (a nested type of
    /// the base).
    fn field_class(&self, graph: &CodeGraph, class: NodeId, written: &str, visible: &HashSet<String>) -> Option<NodeId> {
        let global = written.starts_with("::");
        let written = written.trim_start_matches("::");
        let first = written.split("::").next()?;
        let mut pending = self.extends.get(&class).cloned().unwrap_or_default();
        let mut seen = HashSet::new();
        while let Some(base) = pending.pop() {
            if !seen.insert(base) || seen.len() > 64 {
                continue;
            }
            let names = graph.get_node(base).ok()?.properties.get_string_list_compat("cpp_member_names").unwrap_or_default();
            if names.iter().any(|n| n == first) {
                return None;
            }
            pending.extend(self.extends.get(&base).cloned().unwrap_or_default());
        }
        let mut level = if global { String::new() } else { plain_name(graph.get_node(class).ok()?.properties.get_string("name")?) };
        loop {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            let mut found: Vec<NodeId> = self
                .classes
                .get(&key)
                .into_iter()
                .flatten()
                .filter(|(_, file)| visible.contains(file))
                .map(|(id, _)| *id)
                .collect();
            found.sort_unstable();
            found.dedup();
            if !found.is_empty() {
                return (found.len() == 1).then(|| found[0]);
            }
            if level.is_empty() {
                return None;
            }
            level = level.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
        }
    }

    /// the class a written type names seen from `start` (a class scope or namespace) outwards: at each level a
    /// class definition visible to the site, an explicit specialization with the same arguments, or a repository
    /// alias followed to a unique class (true when an alias made it a pointer); first level with candidates, unique.
    fn resolve_type(&self, written: &str, start: &str, visible: &HashSet<String>, depth: usize) -> Option<(NodeId, bool)> {
        if depth > 8 {
            return None;
        }
        let global = written.trim_start().starts_with("::");
        let written = written.trim().trim_start_matches("::");
        let (base, args) = match written.find('<') {
            // (`Table<int, Apple>::Entry` is no `Table`: reads it)
            Some(_) if !written.trim_end_matches(['*', '&', ' ']).ends_with('>') || instances::parent_of(written).contains('<') => return None,
            Some(i) => (written[..i].trim(), Some(written[i + 1..].rsplit_once('>')?.0.trim())),
            None => (written, None),
        };
        let start = if global { String::new() } else { start.to_owned() };
        for level in levels(&start) {
            let key = if level.is_empty() { base.to_owned() } else { format!("{level}::{base}") };
            if let Some(args) = args {
                let all: Vec<&(NodeId, String, (String, Vec<String>))> = self.partial.get(&key).into_iter().flatten().filter(|(_, f, _)| visible.contains(f)).collect();
                if !all.is_empty() {
                    let named = |text: &str, from: &str| -> CppName {
                        if let Some((id, false)) = self.resolve_type(text, from, visible, depth + 1) {
                            return self.class_names.get(&id).map_or(CppName::Unknown, |n| CppName::Class(n.clone()));
                        }
                        let bare = text.trim().trim_start_matches("::");
                        let target = levels(from).into_iter().find_map(|level| {
                            let key = if level.is_empty() { bare.to_owned() } else { format!("{level}::{bare}") };
                            let found = self.aliases.get(&key)?.iter().filter(|(_, f)| visible.contains(f)).collect::<Vec<_>>();
                            Some(found.first().filter(|first| found.iter().all(|a| a.0 == first.0))?.0.clone())
                        });
                        target.map_or(CppName::Unknown, CppName::Alias)
                    };
                    let entries: Vec<(String, Vec<String>)> = all.iter().map(|(.., one)| one.clone()).collect();
                    let home = target_namespace(&key).to_owned();
                    match cpp_select(&entries, args, &|_, text| named(text, &home), &|text| named(text, &start)) {
                        // (a form with a `requires` of its own: what the header asks is not read here)
                        Some(Some(i)) => return Some((all[i].0, false)).filter(|(id, _)| self.index.classes.get(id).is_none_or(|c| c.asks.is_empty())),
                        Some(None) => return None,
                        None => {}
                    }
                }
            }
            let mut classes: Vec<NodeId> =
                self.classes.get(&key).into_iter().flatten().filter(|(_, f)| visible.contains(f)).map(|(id, _)| *id).collect();
            classes.sort_unstable();
            classes.dedup();
            let aliases: Vec<&(String, String)> =
                self.aliases.get(&key).into_iter().flatten().filter(|(_, f)| visible.contains(f)).collect();
            match (classes.len(), aliases.len()) {
                (0, 0) => {
                    // R2-CPP-02: a member type of a base of the class at this level
                    match self.base_member_type(&level, base, visible, depth) {
                        Some(found) => return found,
                        None => continue,
                    }
                }
                (1, 0) => return Some((classes[0], false)),
                (0, _) if aliases.iter().all(|a| a.0 == aliases[0].0) => {
                    let target = aliases[0].0.trim();
                    let pointer = target.ends_with('*');
                    let bare = target.trim_end_matches(['*', '&', ' ']).trim();
                    let bare = bare.strip_prefix("const ").unwrap_or(bare).trim();
                    if bare.contains('*') {
                        return None;
                    }
                    let (id, inner) = self.resolve_type(bare, target_namespace(&key), visible, depth + 1)?;
                    return Some((id, pointer || inner));
                }
                _ => return None,
            }
        }
        None
    }

    /// the nodes of a graph come in no order: what is taken first must not depend on it.
    fn in_order(&mut self) {
        for all in self.functions.values_mut().chain(self.definitions.values_mut()).chain(self.extends.values_mut()) {
            all.sort_unstable();
        }
        for all in self.classes.values_mut().chain(self.specializations.values_mut()).chain(self.alias_nodes.values_mut()).chain(self.free_functions.values_mut()) {
            all.sort();
        }
        for all in self.aliases.values_mut().chain(self.returns.values_mut()).chain(self.member_fields.values_mut()).chain(self.variables.values_mut()) {
            all.sort();
        }
        for all in self.partial.values_mut() {
            all.sort();
        }
    }

    /// The type `name` a base of the class `level` declares (an alias or a nested class), nearest bases first. None: no base does.
    fn base_member_type(&self, level: &str, name: &str, visible: &HashSet<String>, depth: usize) -> Option<Option<(NodeId, bool)>> {
        let mut near: Vec<NodeId> = self.classes.get(level)?.iter().filter(|(_, f)| visible.contains(f)).map(|(id, _)| *id).collect();
        let mut seen: HashSet<NodeId> = near.iter().copied().collect();
        for _ in 0..16 {
            near = near.iter().flat_map(|id| self.extends.get(id).into_iter().flatten().copied()).filter(|id| seen.insert(*id)).collect();
            if near.is_empty() {
                return None;
            }
            let holders: Vec<&String> = near.iter().filter_map(|id| self.class_names.get(id))
                .filter(|n| self.classes.contains_key(&format!("{n}::{name}")) || self.aliases.contains_key(&format!("{n}::{name}"))).collect();
            match holders[..] {
                [] => {}
                [one] => return Some(self.resolve_type(name, one, visible, depth + 1)),
                _ => return Some(None),
            }
        }
        None
    }

    /// the class a written return type of a free function (`D*`, `D&`, `D`, `std::unique_ptr<D>`) names, and
    /// whether it is a pointer; None for `auto`/`decltype` or anything else.
    fn returned_class(&self, written: &str, scope: &str, visible: &HashSet<String>) -> Option<(NodeId, bool)> {
        let t: Vec<&str> = written.split_whitespace().filter(|w| !matches!(*w, "const" | "volatile" | "inline" | "static" | "constexpr" | "virtual" | "explicit")).collect();
        let t = t.join(" ");
        if t.contains("auto") || t.contains("decltype") {
            return None;
        }
        for smart in ["std::unique_ptr<", "std::shared_ptr<"] {
            if let Some(rest) = t.trim_start_matches("::").strip_prefix(smart) {
                let inner = rest.rsplit_once('>')?.0.trim();
                let (id, _) = self.resolve_type(inner, scope, visible, 0)?;
                return Some((id, true));
            }
        }
        let pointer = t.ends_with('*');
        let bare = t.trim_end_matches(['*', '&', ' ']).trim();
        if bare.contains('*') || bare.contains('&') {
            return None;
        }
        let (id, inner) = self.resolve_type(bare, scope, visible, 0)?;
        Some((id, pointer || inner))
    }

    /// a free function `written` seen from `scope` outwards, one definition: its written return type and scope.
    fn free_return(&self, written: &str, scope: &str, visible: &HashSet<String>) -> Option<(String, String)> {
        let global = written.starts_with("::");
        let written = written.trim_start_matches("::");
        for level in if global { vec![String::new()] } else { levels(scope) } {
            let key = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
            let found: Vec<&(String, String)> =
                self.returns.get(&key).into_iter().flatten().filter(|(f, _)| visible.contains(f)).collect();
            let Some((_, first)) = found.first() else { continue };
            let flat = |t: &str| t.split_whitespace().collect::<String>();
            // declarations and the definition agree on the return type
            return found.iter().all(|(_, r)| flat(r) == flat(first)).then(|| (first.clone(), target_namespace(&key).to_owned()));
        }
        None
    }

    /// the written type of the data member `name` of `class` or of the base that declares it.
    fn field_type(&self, graph: &CodeGraph, class: NodeId, name: &str) -> Option<(NodeId, String)> {
        let declaring = self.declaring(graph, class, name, 0).ok()??;
        let found: Vec<&(String, String)> =
            self.member_fields.get(&declaring).into_iter().flatten().filter(|(n, _)| n == name).collect();
        let [(_, written)] = found[..] else { return None };
        Some((declaring, written.clone()))
    }

    /// the member function a site
    /// `receiver->m(…)` / `receiver.m(…)` binds, from the receiver's declared type (`receiverType`: a parameter or
    /// local of the caller) or a data member of the caller's class `class` (also inherited); `scope` is the caller's
    /// namespace. Err with the reason a site stays open (`dependent_type`, `overload_ambiguous`).
    fn receiver_target(
        &self,
        graph: &CodeGraph,
        class: Option<NodeId>,
        scope: &str,
        site: &Value,
        visible: &HashSet<String>,
        caller: ObjectCv,
    ) -> Result<Option<NodeId>, &'static str> {
        self.receiver.set(None);
        let (Some(receiver), Some(arrow)) = (site["receiver"].as_str(), site["receiverArrow"].as_bool()) else { return Ok(None) };
        let Some(callee) = site["callee"].as_str() else { return Ok(None) };
        let callee: String = callee.split_whitespace().collect();
        let Some(member) = callee.rsplit(['.', '>']).next() else { return Ok(None) };
        if member.is_empty() || !member.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Ok(None);
        }
        let class_scope = class.and_then(|c| graph.get_node(c).ok()).and_then(|n| n.properties.get_string("name").map(plain_name));
        let start = class_scope.clone().unwrap_or_else(|| scope.to_owned());
        let consistent = |pointer: bool| pointer == arrow;
        let mut object = ObjectCv::from_mode(site["receiverCv"].as_str());
        let (receiver_class, template) = if let Some(t) = site["receiverType"].as_str() {
            let Some((kind, rest)) = t.split_once('|') else { return Ok(None) };
            match kind {
                "dep" => return Err("dependent_type"),
                "ptr" | "val" => {
                    let Some((id, alias_pointer)) = self.resolve_type(rest, &start, visible, 0) else { return Ok(None) };
                    if !consistent(kind == "ptr" || alias_pointer) {
                        return Ok(None);
                    }
                    (id, rest.contains('<'))
                }
                "call" => {
                    let Some((f, _)) = rest.rsplit_once('|') else { return Ok(None) };
                    // `auto x = T(…)`: a functional cast to a class
                    if let Some((id, false)) = self.resolve_type(f, &start, visible, 0) {
                        if !consistent(false) {
                            return Ok(None);
                        }
                        (id, f.contains('<'))
                    } else {
                        let Some((ret, fscope)) = self.free_return(f, scope, visible) else { return Ok(None) };
                        let Some((id, pointer)) = self.returned_class(&ret, &fscope, visible) else { return Ok(None) };
                        if !consistent(pointer) {
                            return Ok(None);
                        }
                        (id, false)
                    }
                }
                _ => return Ok(None),
            }
        } else {
            let Some(class) = class else { return Ok(None) };
            let p = &graph.get_node(class).map_err(|_| "")?.properties;
            if !member_lookup(p) {
                return Ok(None);
            }
            if receiver == "std::as_const(*this)" && !arrow {
                if caller == ObjectCv::Unsupported { return Err("unsupported_receiver_cv"); }
                object = ObjectCv::Const;
                (class, false)
            } else if receiver == "this" {
                object = caller;
                if !arrow {
                    return Ok(None);
                }
                (class, false)
            } else {
                // a data member of the class or of the base declaring it
                let Some(names) = p.get_string_list_compat("cpp_member_names") else { return Ok(None) };
                let (owner, fields) = if names.iter().any(|n| n == receiver) {
                    (class, p.get_string_list_compat("cpp_field_types").unwrap_or_default())
                } else {
                    let Some(declaring) = self.declaring(graph, class, receiver, 0).ok().flatten() else { return Ok(None) };
                    let fields = graph.get_node(declaring).ok().and_then(|n| n.properties.get_string_list_compat("cpp_field_types")).unwrap_or_default();
                    (declaring, fields)
                };
                let fields: Vec<String> = fields.into_iter().filter(|f| f.split('|').next() == Some(receiver)).collect();
                let [field] = fields.as_slice() else { return Ok(None) };
                let declaring = graph.get_node(owner).map_err(|_| "unknown_receiver")?;
                object = ObjectCv::field(&declaring.properties, receiver, caller);
                let mut parts = field.split('|').skip(1);
                let (Some(kind), Some(written)) = (parts.next(), parts.next()) else { return Ok(None) };
                if (kind == "ptr") != arrow {
                    return Ok(None);
                }
                // a data member of a class template type (`Box<Item> box_;`)
                if written.contains('<') {
                    let owner_scope = graph.get_node(owner).ok().and_then(|n| n.properties.get_string("name").map(plain_name)).unwrap_or_default();
                    let Some((id, false)) = self.resolve_type(written, &owner_scope, visible, 0) else { return Ok(None) };
                    (id, true)
                } else {
                    let Some(id) = self.field_class(graph, owner, written, visible) else { return Ok(None) };
                    (id, false)
                }
            }
        };
        let arguments = site["arguments"].as_u64().map(|n| n as usize);
        let types = self.argument_types(graph, class, &start, site, visible);
        self.receiver.set(Some(receiver_class));
        // (the receiver is a name: an lvalue)
        self.typed_target_of(graph, receiver_class, member, arguments, types.as_deref(), template, object, Some(true), &[])
    }

    /// the argument types of a site (`argumentTypes`) with their repository class: `this*` is the caller's
    /// class, `field:<n>` the written type of a data member of the caller's class (or a base); unknown → None.
    fn argument_types(
        &self,
        graph: &CodeGraph,
        class: Option<NodeId>,
        start: &str,
        site: &Value,
        visible: &HashSet<String>,
    ) -> Option<Vec<Option<(String, Option<NodeId>)>>> {
        let list = site["argumentTypes"].as_array()?;
        Some(
            list.iter()
                .map(|t| {
                    let t = t.as_str()?;
                    if t == "?" {
                        return None;
                    }
                    let (written, from) = if t == "this*" {
                        let c = class?;
                        (format!("{}*", plain_name(graph.get_node(c).ok()?.properties.get_string("name")?)), start.to_owned())
                    } else if let Some(name) = t.strip_prefix("field:") {
                        let (owner, written) = self.field_type(graph, class?, name)?;
                        (written, plain_name(graph.get_node(owner).ok()?.properties.get_string("name")?))
                    } else {
                        (t.to_owned(), start.to_owned())
                    };
                    let shown = comparable(&written);
                    let bare = written.trim().trim_end_matches(['*', '&', ' ']);
                    let bare = bare.strip_prefix("const ").unwrap_or(bare).trim();
                    let class = self.resolve_type(bare, &from, visible, 0).map(|(id, _)| id);
                    // (`using Key = std::array<uint8_t, 20>;`)
                    let aliased = |shown: String| if written.contains(['*', '<']) { shown } else { Some(self.parameter(&written, &from)).filter(|(_, class)| class.is_none()).map_or(shown, |(t, _)| t) };
                    let shown = if class.is_none() { self.generated_text(bare, &written, &from, None).unwrap_or_else(|| aliased(shown)) } else { shown };
                    Some((shown, class))
                })
                .collect(),
        )
    }
}

/// for a member of a nested class (`cpp_member_lookup` `nested_class`), the class and the classes enclosing it
/// (innermost first) with the names each declares (with its bases); empty for any other class or when a class on the
/// way is not proven or not unique.
fn nested_chain(
    graph: &CodeGraph,
    class: NodeId,
    members: &Members,
    visible: &HashSet<String>,
    extends: &HashMap<NodeId, Vec<NodeId>>,
    memo: &mut HashMap<NodeId, Option<HashSet<String>>>,
) -> Vec<(NodeId, HashSet<String>)> {
    let Ok(node) = graph.get_node(class) else { return Vec::new() };
    if node.properties.get_string("cpp_member_lookup") != Some("nested_class") {
        return Vec::new();
    }
    let mut chain = Vec::new();
    let mut current = class;
    let mut name = node.properties.get_string("name").map(plain_name).unwrap_or_default();
    for _ in 0..16 {
        let Ok(n) = graph.get_node(current) else { return Vec::new() };
        let p = &n.properties;
        let lookup = p.get_string("cpp_member_lookup");
        let names: Option<HashSet<String>> = match lookup {
            Some("proven") => class_scope_names(graph, current, extends, memo, &mut HashSet::new()),
            Some("nested_class") => {
                // its own names and its bases' (all proven)
                let mut names: HashSet<String> = p.get_string_list_compat("cpp_member_names").unwrap_or_default().into_iter().collect();
                let mut bases = extends.get(&current).cloned().unwrap_or_default();
                bases.sort_unstable();
                bases.dedup();
                if Some(bases.len() as i64) != p.get_int("cpp_base_count") {
                    return Vec::new();
                }
                for base in bases {
                    match class_scope_names(graph, base, extends, memo, &mut HashSet::new()) {
                        Some(more) => names.extend(more),
                        None => return Vec::new(),
                    }
                }
                Some(names)
            }
            _ => None,
        };
        let Some(names) = names else { return Vec::new() };
        chain.push((current, names));
        if lookup == Some("proven") {
            return chain;
        }
        // the enclosing class: the qualified name without its last component
        let Some((outer, _)) = name.rsplit_once("::") else { return Vec::new() };
        let found: Vec<NodeId> = members.classes.get(outer).into_iter().flatten().filter(|(_, f)| visible.contains(f)).map(|(id, _)| *id).collect();
        let [one] = found[..] else { return Vec::new() };
        current = one;
        name = outer.to_owned();
    }
    Vec::new()
}

/// the names the class scopes of `class` declare for an unqualified lookup (its
/// members, nested types, enumerators and injected name, and those of its bases, transitively); None when one of
/// them is not proven (`cpp_member_lookup` other than `proven`) or a base written in a base clause is not exactly one
/// repository class (`cpp_base_count` distinct `Extends` targets).
fn class_scope_names(
    graph: &CodeGraph,
    class: NodeId,
    extends: &HashMap<NodeId, Vec<NodeId>>,
    memo: &mut HashMap<NodeId, Option<HashSet<String>>>,
    visiting: &mut HashSet<NodeId>,
) -> Option<HashSet<String>> {
    if let Some(found) = memo.get(&class) {
        return found.clone();
    }
    if !visiting.insert(class) {
        return None;
    }
    let found = (|| {
        let node = graph.get_node(class).ok()?;
        let p = &node.properties;
        // a class whose only errors are calling-convention macros (`WINAPI`)
        // has its names read like a proven class
        if node.node_type != NodeType::Class
            || !(matches!(p.get_string("cpp_member_lookup"), Some("proven" | "convention_macro"))
                || (p.get_string("cpp_member_lookup") == Some("class_macro") && p.get_bool(CLASS_MACROS_PROVEN) == Some(true)))
        {
            return None;
        }
        let mut names: HashSet<String> = p.get_string_list_compat("cpp_member_names")?.into_iter().collect();
        let mut bases: Vec<NodeId> = extends.get(&class).cloned().unwrap_or_default();
        bases.sort_unstable();
        bases.dedup();
        if bases.len() as i64 != p.get_int("cpp_base_count")? {
            return None;
        }
        for base in bases {
            names.extend(class_scope_names(graph, base, extends, memo, visiting)?);
        }
        Some(names)
    })();
    visiting.remove(&class);
    memo.insert(class, found.clone());
    found
}

/// the names a (possibly cut) body of an enumeration declares.
fn enumerators(body: &str) -> Vec<String> {
    let mut text = body.trim_start().trim_start_matches('{').to_owned();
    while let Some(open) = text.find("/*") {
        let close = text[open..].find("*/").map_or(text.len(), |c| open + c + 2);
        text.replace_range(open..close, " ");
    }
    let text: String = text.lines().map(|l| l.split("//").next().unwrap_or("")).filter(|l| !l.trim_start().starts_with('#')).collect::<Vec<_>>().join(" ");
    let (body, whole) = text.split_once('}').map_or((text.as_str(), false), |(b, _)| (b, true));
    let mut depth = 0i32;
    let mut parts: Vec<String> = vec![String::new()];
    for c in body.chars() {
        depth += i32::from(matches!(c, '(' | '{')) - i32::from(matches!(c, ')' | '}'));
        if c == ',' && depth == 0 { parts.push(String::new()) } else if let Some(last) = parts.last_mut() { last.push(c) }
    }
    if !whole {
        parts.pop();
    }
    parts.iter().map(|p| p.split(['=', '[']).next().unwrap_or("").split_whitespace().next().unwrap_or("").to_owned())
        .filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).collect()
}

/// the parameters of a `cpp_template_signature` (`template<typename...>(#0...)`); None with a
/// `requires` clause.
fn template_parameters_of(signature: &str) -> Option<Vec<String>> {
    if signature.contains("requires") {
        return None;
    }
    let (mut depth, mut at) = (0i32, None);
    for (i, c) in signature.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            '(' if depth == 0 => {
                at = Some(i + 1);
                break;
            }
            _ => {}
        }
    }
    let (mut depth, mut out) = (0i32, vec![String::new()]);
    for c in signature[at?..].chars() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' if depth == 0 => break,
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        out.last_mut()?.push(c);
    }
    out.retain(|p| !p.trim().is_empty());
    Some(out)
}

/// The overloads no other one is better than (`f(const std::string&)`, `f(std::string&&)`, not `f(const Path&)`).
fn undominated(viable: &[(NodeId, Vec<u8>)]) -> Vec<(NodeId, Vec<u8>)> {
    let better = |x: &[u8], y: &[u8]| x.iter().zip(y).all(|(a, b)| a <= b) && x.iter().zip(y).any(|(a, b)| a < b);
    viable.iter().filter(|(_, r)| !viable.iter().any(|(_, o)| better(o, r))).cloned().collect()
}

/// the pointers and the array that the declarator of a data member adds to its type
/// (`const char* file_;`, `char buffer[8];`), not kept in the type.
fn field_pointers(written: &str, name: &str, signature: &str) -> &'static str {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let Some(from) = signature.find(written).map(|i| i + written.len()) else { return "" };
    let Some(at) = signature[from..].match_indices(name).map(|(i, _)| from + i)
        .find(|i| !signature[..*i].ends_with(word) && !signature[*i + name.len()..].starts_with(word)) else { return "" };
    let before = signature[from..at].rsplit(',').next().unwrap_or("");
    if before.contains(['(', '=', '{']) {
        return "";
    }
    match before.matches('*').count() + usize::from(signature[at + name.len()..].trim_start().starts_with('[')) {
        0 => "",
        1 => "*",
        _ => "**",
    }
}

fn restore_cross_file_calls(graph: &mut CodeGraph) {
    let constructions: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(CONSTRUCTION))
        .map(|(id, _)| id)
        .collect();
    for id in constructions {
        let _ = graph.delete_edge(id);
    }
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| {
            e.edge_type == EdgeType::Calls
                && matches!(
                    e.properties.get_string("resolver"),
                    Some(CROSS_FILE_CALL | OOL_FREE_CALL | INCLASS_CALL | MEMBER_CALL | MEMBER_RECEIVER | EXPR_RECEIVER | TYPE_CALL | template_instances::INSTANCE_CALL)
                )
        })
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let saved: Vec<(NodeId, Value)> = graph
        .iter_nodes()
        .filter_map(|(id, n)| Some((id, serde_json::from_str(n.properties.get_string(CROSS_FILE_ORIGINAL)?).ok()?)))
        .collect();
    for (id, original) in saved {
        let Ok(node) = graph.get_node(id) else { continue };
        let mut props = node.properties.clone();
        props.remove(CROSS_FILE_ORIGINAL);
        match original["sites"].as_str() {
            Some(sites) => props = props.with("unresolved_call_sites", sites.to_owned()),
            None => { props.remove("unresolved_call_sites"); }
        }
        match original["calls"].as_array() {
            Some(calls) => props = props.with("unresolved_calls", calls.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect::<Vec<String>>()),
            None => { props.remove("unresolved_calls"); }
        }
        match original["count"].as_i64() {
            Some(count) => props = props.with("unresolved_count", count),
            None => { props.remove("unresolved_count"); }
        }
        let _ = graph.update_node_properties(id, props);
    }
}

/// an open site naming a free function binds the unique repository definition of the
/// qualified name C++ lookup finds among the free functions declared or defined in the files visible to the site.
/// the reasons of an open call that names a function, which the choice among the functions of that name can settle.
const B421_FREE_REASONS: [&str; 14] = ["lookup_unproven", "missing_namespace_member", "overloaded_template", "ambiguous_definition", "ambiguous", "template_context", "using_lookup", "missing_definition", "declaration_ambiguity",
    "class_scope_unproven", "inherited_member_unproven", "unsupported_owner", "class_context", "generic_lambda"];

fn cross_file_calls(graph: &mut CodeGraph) {
    let cpp_files: HashSet<String> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("cpp"))
        .filter_map(|(_, n)| n.properties.get_string("path").map(str::to_owned))
        .collect();
    if cpp_files.is_empty() {
        return;
    }
    // free functions: (qualified name) -> declarations/definitions (path, line, definition, internal linkage)
    let mut free: HashMap<String, Vec<(NodeId, String, i64, bool, bool)>> = HashMap::new();
    let mut usings: HashMap<String, bool> = HashMap::new();
    // names a file- or namespace-scope using-declaration brings in (`using std::swap;` -> `swap`)
    let mut declared_usings: HashMap<String, HashSet<String>> = HashMap::new();
    let mut callers = Vec::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        if let Some(path) = unit_file(n) {
            let exported = p.get_string_list_compat(EXPORTED_USINGS).unwrap_or_default();
            let directive = exported.iter().any(|u| u.split('|').nth(1) == Some("*"));
            *usings.entry(path.to_owned()).or_default() |= directive;
            let names = declared_usings.entry(path.to_owned()).or_default();
            names.extend(exported.iter().filter_map(|u| u.split('|').nth(1)).filter(|n| *n != "*").map(str::to_owned));
        }
        if n.node_type != NodeType::Function {
            continue;
        }
        let Some(path) = p.get_string("path").filter(|path| cpp_files.contains(*path)) else { continue };
        if p.get_string("parent_class").is_none() && p.get_bool("is_synthetic") != Some(true) {
            let name = p.get_string("qualified_name").or_else(|| p.get_string("name")).unwrap_or("");
            let definition = p.contains_key("body_prefix") || p.contains_key("cpp_special_definition");
            free.entry(plain_name(name)).or_default().push((
                id,
                path.to_owned(),
                p.get_int("line_start").unwrap_or(0),
                definition,
                p.get_bool("cpp_internal_linkage") == Some(true),
            ));
        }
        if p.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    // the graph hands its nodes out in no order
    callers.sort_unstable();
    for all in free.values_mut() {
        all.sort_unstable();
    }
    let mut units = TranslationUnits::new(graph);
    // the files declaring a free function of each namespace (and of its enclosing ones)
    let mut namespace_files: HashMap<String, HashSet<String>> = HashMap::new();
    for (name, found) in &free {
        let mut rest = name.as_str();
        while let Some((outer, _)) = rest.rsplit_once("::") {
            namespace_files.entry(outer.to_owned()).or_default().extend(found.iter().map(|(_, f, ..)| f.clone()));
            rest = outer;
        }
    }
    let mut leaves: HashMap<String, Vec<String>> = HashMap::new();
    for name in free.keys() {
        leaves.entry(name.rsplit("::").next().unwrap_or(name).to_owned()).or_default().push(name.clone());
    }
    for all in leaves.values_mut() {
        all.sort_unstable();
    }
    // out-of-class member definitions bound to their class
    let mut extends: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    let mut owners: HashMap<NodeId, NodeId> = HashMap::new();
    for (_, e) in graph.iter_edges() {
        if e.edge_type == EdgeType::Extends {
            extends.entry(e.source_id).or_default().push(e.target_id);
        } else if e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(OUT_OF_LINE) {
            owners.insert(e.source_id, e.target_id);
        }
    }
    // member functions of the C++ classes, in-class definitions bound to their class, out-of-line
    // definitions of in-class declarations, classes by name
    let mut members = Members {
        functions: HashMap::new(),
        definitions: HashMap::new(),
        extends: extends.clone(),
        classes: HashMap::new(),
        specializations: HashMap::new(),
        partial: HashMap::new(),
        class_names: HashMap::new(),
        aliases: HashMap::new(),
        alias_nodes: HashMap::new(),
        returns: HashMap::new(),
        member_fields: HashMap::new(),
        variables: HashMap::new(),
        free_functions: HashMap::new(),
        template_functions: HashMap::new(),
        enumerators: HashMap::new(),
        enum_nodes: HashMap::new(),
        auto_returns: HashMap::new(),
        unlinked: HashSet::new(),
        proto: generated_protos(&units),
        enums: HashMap::new(),
        values: Default::default(),
        chain: Default::default(),
        possible: Default::default(),
        receiver: Default::default(),
        index: Default::default(),
        member_definitions: owners.keys().copied().collect(),
        macro_locals: macro_functions::locals_of(graph),
        owner_of: HashMap::new(),
        macro_calls: graph.iter_nodes().filter(|(_, n)| n.properties.get_string("cpp_kind") == Some("macro")).filter_map(|(_, n)| {
            let name = n.properties.get_string("name")?;
            Some((name.to_owned(), n.properties.get_string("cpp_macro_call").unwrap_or("").to_owned()))
        }).fold(HashMap::new(), |mut all: HashMap<String, HashSet<String>>, (name, call)| {
            all.entry(name).or_default().insert(call);
            all
        }),
    };
    let mut inclass: HashMap<NodeId, NodeId> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        if let Some(path) = unit_file(n) {
            for v in p.get_string_list_compat("cpp_namespace_variables").unwrap_or_default() {
                let parts: Vec<&str> = v.splitn(3, '|').collect();
                if let [namespace, name, written] = parts.as_slice() {
                    let key = if namespace.is_empty() { (*name).to_owned() } else { format!("{namespace}::{name}") };
                    members.variables.entry(key).or_default().push(((*written).to_owned(), path.to_owned()));
                }
            }
        }
        if n.node_type == NodeType::Class && !p.contains_key("cpp_member_lookup") {
            let attributes = p.get_string_list_compat("attributes").unwrap_or_default();
            if let Some(name) = p.get_string("name").filter(|_| attributes.iter().any(|a| a == "enum")) {
                let scoped = attributes.iter().any(|a| a == "enum_class" || a == "enum_struct");
                members.enums.entry(plain_name(name)).and_modify(|s| *s |= scoped).or_insert(scoped);
                members.enum_nodes.entry(plain_name(name)).or_default().push((id, p.get_string("path").unwrap_or("").to_owned()));
                if !scoped && !name.contains("_anonymous_enum") {
                    let own = plain_name(name);
                    let space = target_namespace(&own);
                    for enumerator in enumerators(p.get_string("body_prefix").unwrap_or("")) {
                        let key = if space.is_empty() { enumerator } else { format!("{space}::{enumerator}") };
                        let all = members.enumerators.entry(key).or_default();
                        if !all.contains(&own) {
                            all.push(own.clone());
                        }
                    }
                }
            }
        }
        if n.node_type == NodeType::Class
            && p.contains_key("body_prefix")
            && p.contains_key("cpp_member_lookup")
            && p.get_bool("is_synthetic") != Some(true)
        {
            if let (Some(name), Some(path)) = (p.get_string("name"), p.get_string("path")) {
                members.class_names.insert(id, plain_name(name));
                if !name.contains('<') {
                    members.classes.entry(plain_name(name)).or_default().push((id, path.to_owned()));
                } else if !name.trim_end().ends_with('>') {
                    // (`class List<T>::Private {…}`, written outside its class, is no specialization of `List`)
                    members.classes.entry(plain_name(name)).or_default().push((id, path.to_owned()));
                } else if let Some(i) = name.find('<') {
                    // an explicit specialization `Box<Item>`, by its arguments without qualifiers
                    let args = name[i + 1..].rsplit_once('>').map_or("", |(a, _)| a);
                    let key = format!("{}<{}>", plain_name(&name[..i]), unqualified(args));
                    let names = p.get_string_list_compat("cpp_template_names").unwrap_or_default();
                    members.partial.entry(plain_name(&name[..i])).or_default().push((id, path.to_owned(), (args.to_owned(), names)));
                    members.specializations.entry(key).or_default().push((id, path.to_owned()));
                }
            }
        }
        // repository type aliases, free function definitions with a written return type
        if p.get_string("language") != Some("cpp") {
            continue;
        }
        let Some(path) = p.get_string("path") else { continue };
        if n.node_type == NodeType::Type {
            if let (Some(name), Some(signature)) = (p.get_string("qualified_name").or_else(|| p.get_string("name")), p.get_string("signature")) {
                let leaf = name.rsplit("::").next().unwrap_or(name);
                if let Some(target) = alias_target(signature, leaf) {
                    members.aliases.entry(plain_name(name)).or_default().push((target, path.to_owned()));
                    members.alias_nodes.entry(plain_name(name)).or_default().push((id, path.to_owned()));
                }
            }
        }
        if n.node_type == NodeType::Function && p.get_string("parent_class").is_none() && p.get_string("cpp_template_signature").is_some_and(|s| !s.starts_with("template<>")) {
            if let Some(name) = p.get_string("qualified_name").or_else(|| p.get_string("name")) {
                members.template_functions.entry(plain_name(name)).or_default().push((id, path.to_owned()));
            }
        }
        if n.node_type == NodeType::Function
            && p.get_string("parent_class").is_none()
            && (p.contains_key("body_prefix") || p.contains_key("cpp_special_definition") || p.get_bool("is_signature") == Some(true))
        {
            // the written return type with its declarator (`Derived* make_derived()`), from the signature of the
            // definition or of a prototype the site may see
            if let (Some(name), Some(signature)) = (p.get_string("qualified_name").or_else(|| p.get_string("name")), p.get_string("signature")) {
                let leaf = plain_name(name);
                let leaf = leaf.rsplit("::").next().unwrap_or(&leaf).to_owned();
                if let Some(ret) = signature_return(signature, &leaf) {
                    members.returns.entry(plain_name(name)).or_default().push((path.to_owned(), ret));
                    members.free_functions.entry(plain_name(name)).or_default().push((id, path.to_owned()));
                }
            }
        }
    }
    // the data members of each class (`Variable` `is_field` contained by the class)
    for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains) {
        let Ok(target) = graph.get_node(e.target_id) else { continue };
        if target.node_type == NodeType::Variable && target.properties.get_bool("is_field") == Some(true) {
            if let (Some(name), Some(t)) = (target.properties.get_string("name"), target.properties.get_string("type_annotation")) {
                let leaf = name.rsplit("::").next().unwrap_or(name);
                let t = format!("{t}{}", field_pointers(t, leaf, target.properties.get_string("signature").unwrap_or("")));
                members.member_fields.entry(e.source_id).or_default().push((name.rsplit("::").next().unwrap_or(name).to_owned(), t.to_owned()));
            }
        }
    }
    let class_ids: HashSet<NodeId> =
        members.classes.values().chain(members.specializations.values()).flatten().map(|(id, _)| *id).collect();
    for (_, e) in graph.iter_edges() {
        if e.edge_type == EdgeType::Contains && class_ids.contains(&e.source_id) {
            let Ok(target) = graph.get_node(e.target_id) else { continue };
            if target.node_type != NodeType::Function || !target.properties.contains_key("parent_class") {
                continue;
            }
            members.functions.entry(e.source_id).or_default().push(e.target_id);
            if target.properties.contains_key("body_prefix") {
                inclass.insert(e.target_id, e.source_id);
            }
        } else if e.edge_type == EdgeType::Implements && e.properties.get_string("resolver") == Some(OUT_OF_LINE) {
            members.definitions.entry(e.target_id).or_default().push(e.source_id);
        }
    }
    // the member declarations whose out-of-line definitions are not linked to them
    {
        let mut bodies: HashSet<String> = HashSet::new();
        for (id, n) in graph.iter_nodes() {
            let p = &n.properties;
            if n.node_type == NodeType::Function && p.contains_key("body_prefix") && !inclass.contains_key(&id) && p.get_string("language") == Some("cpp") {
                if let Some(name) = p.get_string("qualified_name").or_else(|| p.get_string("name")) {
                    bodies.insert(plain_name(name));
                }
            }
        }
        for member in members.functions.values().flatten() {
            if members.definitions.get(member).is_some_and(|d| !d.is_empty()) {
                continue;
            }
            let Ok(node) = graph.get_node(*member) else { continue };
            // (`C() = default;` is defined where it is declared)
            if node.properties.contains_key("body_prefix") || node.properties.contains_key("cpp_special_definition") {
                continue;
            }
            if let Some(name) = node.properties.get_string("qualified_name").or_else(|| node.properties.get_string("name")) {
                if bodies.contains(&plain_name(name)) {
                    members.unlinked.insert(*member);
                }
            }
        }
    }
    members.in_order();
    members.owner_of = members.functions.iter().flat_map(|(class, all)| all.iter().map(|f| (*f, *class))).collect();
    let mut scope_memo: HashMap<NodeId, Option<HashSet<String>>> = HashMap::new();
    // files exporting a using-directive (namespace|*)
    let directive_files: HashSet<String> = usings.iter().filter(|(_, d)| **d).map(|(f, _)| f.clone()).collect();
    let mut directive_index = DirectiveIndex::new(graph);
    directive_index.namespaces.extend(members.proto.namespaces.iter().cloned());
    members.index = instances::Index::new(graph, &directive_index);
    let directive_index = directive_index;
    // the return type of the definitions with an `auto` return type, from their `return`
    // statements typed in the definition's own context (twice: one may return the call of another)
    let auto_definitions: Vec<(NodeId, Vec<Value>)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::Function)
        .filter_map(|(id, n)| Some((id, serde_json::from_str::<Vec<Value>>(n.properties.get_string("cpp_return_exprs")?).ok()?)))
        .collect();
    for _ in 0..2 {
        let mut found = Vec::new();
        for (id, exprs) in &auto_definitions {
            if members.auto_returns.contains_key(id) || exprs.iter().any(Value::is_null) {
                continue;
            }
            let Ok(node) = graph.get_node(*id) else { continue };
            let p = &node.properties;
            // (a template: at each call, see `expressions.rs`)
            if p.contains_key("cpp_template_signature") {
                continue;
            }
            let Some(path) = p.get_string("path") else { continue };
            let visible = units.visible(path).unwrap_or_else(|| units.closure(path));
            let owner_class = owners.get(id).or_else(|| inclass.get(id)).copied();
            let scope = target_namespace(&plain_name(p.get_string("name").unwrap_or(""))).to_owned();
            let start = owner_class
                .and_then(|c| graph.get_node(c).ok())
                .and_then(|n| n.properties.get_string("name").map(plain_name))
                .unwrap_or_else(|| scope.clone());
            let ctx = receiver_expr::TypeContext {
                class: owner_class,
                start: &start,
                visible: &visible,
                path,
                line: p.get_int("line_end").unwrap_or(i64::MAX),
                begin: p.get_int("line_start").unwrap_or(0),
                cv: ObjectCv::caller(&p),
                directives: &directive_index,
            };
            let types: Option<Vec<(String, String)>> = exprs.iter().map(|e| members.expression_type(graph, e, &ctx, 0)
                .or_else(|| ctx.reader(&members, graph).eval(e, 0).map(|v| (v.t, String::new())))).collect();
            let Some(types) = types else { continue };
            if types.iter().all(|(t, _)| comparable(t) == comparable(&types[0].0)) {
                found.push((*id, types[0].clone()));
            }
        }
        members.auto_returns.extend(found);
    }
    // the constructor each construction calls
    let mut constructed: Vec<(NodeId, NodeId, codegraph::PropertyMap)> = Vec::new();
    for (id, node) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Function) {
        let p = &node.properties;
        let Some(sites) = p.get_string("cpp_constructions").and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok()) else { continue };
        let Some(path) = p.get_string("path") else { continue };
        let visible = units.visible(path).unwrap_or_else(|| units.closure(path));
        let owner_class = owners.get(&id).or_else(|| inclass.get(&id)).copied();
        let start = owner_class
            .and_then(|c| graph.get_node(c).ok())
            .and_then(|n| n.properties.get_string("name").map(plain_name))
            .unwrap_or_else(|| target_namespace(&plain_name(p.get_string("name").unwrap_or(""))).to_owned());
        for site in &sites {
            let ctx = receiver_expr::TypeContext {
                class: owner_class,
                start: &start,
                visible: &visible,
                path,
                line: site["line"].as_i64().unwrap_or(i64::MAX),
                begin: p.get_int("line_start").unwrap_or(0),
                cv: ObjectCv::caller(p),
                directives: &directive_index,
            };
            let Some(target) = members.constructor(graph, site, &ctx) else { continue };
            constructed.push((id, target, codegraph::PropertyMap::new()
                .with("resolver", CONSTRUCTION).with("resolved_by", CONSTRUCTION).with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static").with("binding", site["callee"].as_str().unwrap_or("").to_owned())
                .with("is_direct", true).with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned())
                .with("call_site_line", site["line"].as_i64().unwrap_or(0)).with("call_site_column", site["column"].as_i64().unwrap_or(0))
                .with("call_site_end_line", site["endLine"].as_i64().unwrap_or(0)).with("call_site_end_column", site["endColumn"].as_i64().unwrap_or(0))));
        }
    }
    for (from, to, props) in constructed {
        let _ = graph.add_edge(from, to, EdgeType::Calls, props);
    }
    for caller in callers {
        let Ok(node) = graph.get_node(caller) else { continue };
        let p = node.properties.clone();
        let (Some(path), Some(raw)) = (p.get_string("path"), p.get_string("unresolved_call_sites")) else { continue };
        let Ok(sites) = serde_json::from_str::<Vec<Value>>(raw) else { continue };
        let path = path.to_owned();
        let scope = target_namespace(&plain_name(p.get_string("name").unwrap_or(""))).to_owned();
        let visible = units.visible(&path).unwrap_or_else(|| units.closure(&path));
        let directive = visible.iter().any(|f| usings.get(f).copied().unwrap_or(false));
        // for an out-of-class member definition of a class whose scopes are proven,
        // the namespace enclosing the class (where the lookup continues after the class scopes) and their names
        // and for a member function defined in its class body
        let in_class = !owners.contains_key(&caller) && inclass.contains_key(&caller);
        let owner_class = owners.get(&caller).or_else(|| inclass.get(&caller)).copied();
        // a member of a nested class looks up unqualified names in the nested class, then in the classes
        // enclosing it (innermost first), then in the namespace of the outermost
        let nested: Vec<(NodeId, HashSet<String>)> = owner_class
            .map(|class| nested_chain(graph, class, &members, &visible, &extends, &mut scope_memo))
            .unwrap_or_default();
        let member_scope: Option<(String, HashSet<String>)> = owner_class.and_then(|class| {
            let names = class_scope_names(graph, class, &extends, &mut scope_memo, &mut HashSet::new())?;
            let class_name = plain_name(graph.get_node(class).ok()?.properties.get_string("name")?);
            Some((target_namespace(&class_name).to_owned(), names))
        }).or_else(|| {
            // the namespace of the outermost enclosing class, the names of every class of the chain
            let (outermost, _) = nested.last()?;
            let class_name = plain_name(graph.get_node(*outermost).ok()?.properties.get_string("name")?);
            Some((target_namespace(&class_name).to_owned(), nested.iter().flat_map(|(_, n)| n.iter().cloned()).collect()))
        });
        let foreign_directive = visible.iter().any(|f| *f != path && directive_files.contains(f));
        // a free function name declared where the site sees it (same file: before the site)
        let declared = |key: &str, line: i64| {
            free.get(key).is_some_and(|found| {
                found.iter().any(|(_, f, start, _, _)| visible.contains(f) && (*f != path || *start <= line))
            })
        };
        // the unqualified lookup of `leaf` from namespace `start` at `line`, with the namespaces
        // the using-directives in force nominate (their names appear in the nearest namespace enclosing both the
        // directive and the nominated namespace, [namespace.udir]/2)
        // and the namespace-scope using-declarations of `leaf` in force (each one a
        // declaration, in its scope, of the function it names; `""`: anything else)
        let walk = |start: &str, leaf: &str, line: i64| -> DirectiveWalk {
            let declarations = directive_index.declarations_of(&visible, &path, start, leaf, line);
            let nominated = match directive_index.nominated(&visible, &path, start, line, leaf) {
                None if declarations.is_empty() => return DirectiveWalk::None,
                None => Vec::new(),
                Some(None) => return DirectiveWalk::Unresolved,
                Some(Some(list)) => list,
            };
            let mut level = start.to_owned();
            loop {
                let mut hits: Vec<String> = Vec::new();
                let key = if level.is_empty() { leaf.to_owned() } else { format!("{level}::{leaf}") };
                if declared(&key, line) {
                    hits.push(key.clone());
                }
                if directive_index.others.contains(&key) {
                    hits.push(String::new());
                }
                for (scope, written) in &declarations {
                    if *scope == level {
                        match directive_index.declared_function(scope, written) {
                            Some(target) if free.contains_key(&target) => hits.push(target),
                            _ => hits.push(String::new()),
                        }
                    }
                }
                for (at, n) in &nominated {
                    if *at == level {
                        let key = format!("{n}::{leaf}");
                        // a function of internal linkage (anonymous namespace, `static`) of
                        // a file the site does not see is never a candidate
                        if free.get(&key).is_some_and(|found| {
                            found.iter().any(|(_, f, start, _, internal)| !*internal || (visible.contains(f) && (*f != path || *start <= line)))
                        }) {
                            hits.push(key.clone());
                        }
                        if directive_index.others.contains(&key) {
                            hits.push(String::new());
                        }
                    }
                }
                hits.sort();
                hits.dedup();
                if !hits.is_empty() || level.is_empty() {
                    return DirectiveWalk::Hits(hits);
                }
                level = level.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
            }
        };
        let mut bound = Vec::new();
        // the sites with a definition per build configuration
        let mut builds: Vec<(usize, Vec<NodeId>, String, &'static str)> = Vec::new();
        // the reason a member site stays open (`dependent_type`, `overload_ambiguous`)
        let mut reasons: Vec<(usize, &'static str)> = Vec::new();
        for (index, site) in sites.iter().enumerate() {
            let Some(callee) = site["callee"].as_str() else { continue };
            *members.values.borrow_mut() = site["argumentValues"].as_str().unwrap_or("").to_owned();
            // `d->run()` where a macro declares a `d` in force, and the source another further out: open
            if macro_hides(&members, &path, p.get_int("line_start").unwrap_or(0), site).is_some() {
                continue;
            }
            // a lambda site is resolved here by the reason of its lookup
            let reason = site["lambdaReason"].as_str().or_else(|| site["reason"].as_str()).unwrap_or("");
            // an unqualified call in a generic lambda is also looked up through its arguments when the
            // lambda is instantiated: it is the lookup of the function around it when one scope alone declares the name
            // (likewise in a function template)
            let instantiated = reason == "generic_lambda" || reason == "template_context" && !callee.contains(['<', ':', '.', '>']);
            // a qualified call with no template argument is looked up where it is written, also in a
            // template or a generic lambda (its first name no parameter of the template); one in the body of a constructor is looked
            // up as in any other member
            let first = callee.trim_start_matches("::").split("::").next().unwrap_or("").trim();
            let qualified_there = matches!(reason, "template_context" | "generic_lambda") && callee.contains("::") && !callee.contains(['<', '.', '>'])
                && !p.get_string_list_compat("cpp_template_types").unwrap_or_default().iter().chain(p.get_string_list_compat("cpp_template_names").unwrap_or_default().iter()).any(|t| t == first);
            // (also `f<T>(…)` and an unqualified name)
            let in_constructor = reason == "macro_or_constructor_context" && !in_class && !callee.contains('.') && !callee.contains("->")
                && (callee.trim_end().ends_with('>') || !callee.contains(['<', '>']))
                && owner_class.and_then(|c| graph.get_node(c).ok()).and_then(|n| n.properties.get_string("name").map(plain_name))
                    .is_some_and(|class| p.get_string("name").map(plain_name).is_some_and(|own| {
                        let leaf = |s: &str| s.rsplit("::").next().unwrap_or(s).trim_start_matches('~').trim().to_owned();
                        leaf(&own) == leaf(&class)
                    }));
            let reason = if qualified_there || in_constructor {
                match (owner_class, in_class) {
                    (None, _) => "missing_definition",
                    (Some(_), true) => "class_context",
                    (Some(_), false) => "unsupported_owner",
                }
            } else if instantiated {
                let scopes = leaves.get(plain_name(callee).as_str()).map_or(0, |all| all.iter().filter(|key| declared(key, i64::MAX)).count());
                // (a member of the class comes first)
                let own = owner_class.is_some_and(|class| site["arguments"].as_u64()
                    .is_some_and(|n| members.arity_candidates(graph, class, &plain_name(callee), n as usize).is_some_and(|all| !all.is_empty())));
                // (`T(…)` of a class: no function has that name)
                // (nor a parameter of the templates around the call)
                let parameter = p.contains_key("cpp_template_signature") && p.get_string_list_compat("cpp_template_types").is_none_or(|all| all.iter().any(|t| t == callee))
                    || owner_class.and_then(|c| graph.get_node(c).ok()).is_some_and(|c| c.properties.get_string_list_compat("cpp_template_names").is_some_and(|all| all.iter().any(|t| t == callee)));
                let class = || {
                    if parameter {
                        return false;
                    }
                    let start = owner_class.and_then(|c| graph.get_node(c).ok()).and_then(|n| n.properties.get_string("name").map(plain_name)).unwrap_or_else(|| scope.clone());
                    members.names_class(&plain_name(callee), &receiver_expr::TypeContext {
                        class: owner_class, start: &start, visible: &visible, path: &path, line: site["line"].as_i64().unwrap_or(i64::MAX),
                        begin: p.get_int("line_start").unwrap_or(0),
                        cv: ObjectCv::caller(&p), directives: &directive_index,
                    })
                };
                if !own && !(scopes == 0 && class()) && (scopes != 1 || ARGUMENT_LOOKUP.contains(&callee)) {
                    continue;
                }
                match (owner_class, in_class) {
                    (None, _) => "missing_definition",
                    (Some(_), true) => "class_context",
                    (Some(_), false) => "unsupported_owner",
                }
            } else {
                reason
            };
            // the types of the arguments of an unqualified call of a member, also from their expressions
            let written_types = || {
                let start = owner_class.and_then(|c| graph.get_node(c).ok()).and_then(|n| n.properties.get_string("name").map(plain_name)).unwrap_or_else(|| scope.clone());
                let ctx = receiver_expr::TypeContext {
                    class: owner_class, start: &start, visible: &visible, path: &path, line: site["line"].as_i64().unwrap_or(i64::MAX),
                    begin: p.get_int("line_start").unwrap_or(0),
                    cv: ObjectCv::caller(&p), directives: &directive_index,
                };
                members.refine_values(graph, &site["argumentExprs"], &ctx);
                members.typed_arguments(graph, &site["argumentTypes"], &site["argumentExprs"], &ctx)
            };
            // the overloads of a member that a dependent argument may reach
            let dependent = |class: NodeId, name: &str| -> Option<Vec<NodeId>> {
                if site["dependent"] != true {
                    return None;
                }
                let start = owner_class.and_then(|c| graph.get_node(c).ok()).and_then(|n| n.properties.get_string("name").map(plain_name)).unwrap_or_else(|| scope.clone());
                let ctx = receiver_expr::TypeContext {
                    class: owner_class, start: &start, visible: &visible, path: &path, line: site["line"].as_i64().unwrap_or(i64::MAX),
                    begin: p.get_int("line_start").unwrap_or(0),
                    cv: ObjectCv::caller(&p), directives: &directive_index,
                };
                Some(members.possible_members(graph, class, name, site, &ctx)).filter(|all| (2..=32).contains(&all.len()))
            };
            // a member call through a data member (or `this`) of the caller's class;
            // or through a parameter or local of the caller with a written type
            if reason == "indirect_expression" && site["receiver"].is_string() {
                match members.receiver_target(graph, owner_class, &scope, site, &visible, ObjectCv::caller(&p)) {
                    Ok(Some(target)) => {
                        bound.push((index, target, callee.to_owned(), MEMBER_RECEIVER));
                        continue;
                    }
                    Err(why) if !why.is_empty() && site.get("receiverExpr").is_none() => {
                        reasons.push((index, why));
                        continue;
                    }
                    Err(why) if why == "overload_ambiguous" && site["dependent"] == true && members.receiver.get().is_some_and(|class| dependent(class, member_leaf(callee)).is_some()) => {
                        let class = members.receiver.get().expect("a receiver class");
                        builds.push((index, dependent(class, member_leaf(callee)).unwrap_or_default(), callee.to_owned(), "dispatch"));
                        continue;
                    }
                    // the argument expressions may decide the overload below; any other
                    // refusal (`const_conflict`, unsupported qualifiers) stands
                    Err(why) if why == "overload_ambiguous" => reasons.push((index, why)),
                    Err(why) if !why.is_empty() => {
                        reasons.push((index, why));
                        continue;
                    }
                    _ => {}
                }
                if site.get("receiverExpr").is_none() {
                    continue;
                }
            }
            // the receiver typed from its expression (a local
            // `auto`, a range `for`, a chain, a field, a lambda parameter or capture), the usings in force followed
            if matches!(reason, "indirect_expression" | "deferred_body") && site.get("receiverExpr").is_some() {
                let class_scope = owner_class
                    .and_then(|c| graph.get_node(c).ok())
                    .and_then(|n| n.properties.get_string("name").map(plain_name));
                let start = class_scope.unwrap_or_else(|| scope.clone());
                let ctx = receiver_expr::TypeContext {
                    class: owner_class,
                    start: &start,
                    visible: &visible,
                    path: &path,
                    line: site["line"].as_i64().unwrap_or(i64::MAX),
                    begin: p.get_int("line_start").unwrap_or(0),
                    cv: ObjectCv::caller(&p),
                    directives: &directive_index,
                };
                match members.expression_target(graph, site, &ctx) {
                    Ok(Some(target)) => {
                        reasons.retain(|(i, _)| *i != index);
                        bound.push((index, target, callee.to_owned(), EXPR_RECEIVER));
                    }
                    Err("overload_ambiguous") if members.receiver.get().is_some_and(|class| dependent(class, member_leaf(callee)).is_some()) => {
                        reasons.retain(|(i, _)| *i != index);
                        let class = members.receiver.get().expect("a receiver class");
                        builds.push((index, dependent(class, member_leaf(callee)).unwrap_or_default(), callee.to_owned(), "dispatch"));
                    }
                    Err(why) if !why.is_empty() && !reasons.iter().any(|(i, _)| *i == index) => reasons.push((index, why)),
                    _ => {}
                }
                continue;
            }
            // an unqualified call from a member of a nested class
            // R2-CPP-04: a using-declaration of the block names another function before the class is looked at
            let block_using = site["usingWritten"].as_array().is_some_and(|all| all.iter().filter_map(Value::as_str)
                .any(|w| w.rsplit_once("::").is_some_and(|(_, leaf)| leaf == plain_name(callee))));
            if block_using && !callee.contains("::") && (owner_class.is_some() || member_scope.is_some()) {
                continue;
            }
            if nested.len() > 1
                && (reason == "unsupported_owner" || INCLASS_REASONS.contains(&reason))
                && !callee.contains("::") && !callee.contains('.') && !callee.contains("->")
            {
                let written = plain_name(callee);
                let arguments = site["arguments"].as_u64().map(|n| n as usize);
                if let Some((class, _)) = nested.iter().find(|(_, names)| names.contains(&written)) {
                    let types = written_types();
                    match members.typed_target(graph, *class, &written, arguments, types.as_deref(), false, ObjectCv::Unknown) {
                        Ok(Some(target)) => bound.push((index, target, callee.to_owned(), MEMBER_CALL)),
                        Err(why) => match dependent(*class, &written) {
                            Some(all) => builds.push((index, all, callee.to_owned(), "member")),
                            None => reasons.push((index, why)),
                        },
                        _ => {}
                    }
                    continue;
                }
            }
            // an unqualified call from a member of a class that itself declares a member
            // function of that name: the class member lookup stops at the class (its bases and any namespace a using
            // brings are never reached), also when the class has bases outside the repository
            if member_scope.is_none()
                && (matches!(reason, "using_lookup" | "unsupported_owner") || in_class && INCLASS_REASONS.contains(&reason))
                && !callee.contains("::") && !callee.contains('.') && !callee.contains("->")
            {
                let written = plain_name(callee);
                let arguments = site["arguments"].as_u64().map(|n| n as usize);
                // or a base of the repository that declares it
                let own = owner_class.map(|class| match members.declaring(graph, class, &written, 0) {
                    Ok(Some(base)) => base,
                    _ => class,
                });
                if let (Some(class), Some(arguments)) = (own, arguments) {
                    if !written.is_empty() && members.arity_candidates(graph, class, &written, arguments).is_some_and(|found| !found.is_empty()) {
                        let types = written_types();
                        match members.choose(graph, class, &written, arguments, types.as_deref(), ObjectCv::caller(&p), Some(true), &[]) {
                            Ok(Some(target)) => bound.push((index, target, callee.to_owned(), MEMBER_CALL)),
                            Err(why) => match dependent(class, &written) {
                                Some(all) => builds.push((index, all, callee.to_owned(), "member")),
                                None => reasons.push((index, why)),
                            },
                            _ => {}
                        }
                        continue;
                    }
                }
            }
            let class_start = owner_class
                .and_then(|c| graph.get_node(c).ok())
                .and_then(|n| n.properties.get_string("name").map(plain_name))
                .unwrap_or_else(|| scope.clone());
            let ctx = receiver_expr::TypeContext {
                class: owner_class,
                start: &class_start,
                visible: &visible,
                path: &path,
                line: site["line"].as_i64().unwrap_or(i64::MAX),
                begin: p.get_int("line_start").unwrap_or(0),
                cv: ObjectCv::caller(&p),
                directives: &directive_index,
            };
            // what an overload set with no single best function leaves: one for each build configuration
            // or every one an argument of dependent type may reach (
            // in a generic lambda or a template it has a type for each instantiation)
            let several = |definitions: &[NodeId]| -> Option<(Vec<NodeId>, &'static str)> {
                let possible = members.possible.borrow().clone();
                if possible.len() < definitions.len() && per_build(graph, &possible, "") {
                    return Some((possible, "cfg_alternative"));
                }
                (site["dependent"] == true && (2..=32).contains(&possible.len())).then_some((possible, "dispatch"))
            };
            let overload = |definitions: &[NodeId], qualified: &str| match definitions {
                [_, _, ..] if site["arguments"].is_u64() => {
                    members.possible.borrow_mut().clear();
                    members.free_overload_of(graph, definitions, qualified, site, &ctx)
                }
                _ => {
                    members.possible.borrow_mut().clear();
                    None
                }
            };
            // the function an unqualified call finds by its name must take the arguments; the namespaces of
            // the arguments' types are looked up too ([basic.lookup.argdep])
            let settle = |definitions: Vec<NodeId>, qualified: Option<&str>| -> Vec<NodeId> {
                if callee.contains("::") || callee.contains('<') {
                    return definitions;
                }
                let leaf = plain_name(callee);
                let associated = |namespace: &str| -> Vec<NodeId> {
                    let key = if namespace.is_empty() { leaf.clone() } else { format!("{namespace}::{leaf}") };
                    if Some(key.as_str()) == qualified {
                        return Vec::new();
                    }
                    free.get(&key).into_iter().flatten().filter(|(_, _, _, definition, internal)| *definition && !*internal).map(|(id, ..)| *id).collect()
                };
                members.settled(graph, definitions, qualified, &leaf, site, &ctx, &associated)
            };
            // `C(…)` with `using C = T;` in the block: a construction of `T`
            if let Some(target) = site["blockType"].as_str() {
                let written = plain_name(target);
                if let Some(target) = members.type_target(graph, &written, target.starts_with("::"), site, &ctx).filter(|t| *t != caller) {
                    bound.push((index, target, callee.to_owned(), TYPE_CALL));
                }
                continue;
            }
            // `C(…)` with `using n::C;` in the block
            if let Some(named) = site["blockUsing"].as_str().filter(|named| members.names_class(named, &ctx)) {
                if let Some(target) = members.type_target(graph, named.trim_start_matches("::"), named.starts_with("::"), site, &ctx).filter(|t| *t != caller) {
                    bound.push((index, target, callee.to_owned(), TYPE_CALL));
                }
                continue;
            }
            // `T(…)` of a repository class or alias, `C::f(…)` of a static member function
            if TYPE_REASONS.contains(&reason) && !callee.contains('.') && !callee.contains("->") {
                let written = plain_name(callee);
                let leaf = written.rsplit("::").next().unwrap_or(&written);
                // a function of that name some visible file declares may be what the call names
                // (`Box::Box`, defined out of its class, is no function `Box`)
                // (`a::C::make` names no `make` of another scope; with `a::C` a class, no free function at all)
                let class = written.rsplit_once("::").is_some_and(|(class, _)| members.names_class(class, &ctx));
                let function = !class && leaves.get(leaf).into_iter().flatten()
                    .any(|key| target_namespace(key).rsplit("::").next() != Some(leaf) && declared(key, i64::MAX));
                if !function {
                    if let Some(target) = members.type_target(graph, &written, callee.trim_start().starts_with("::"), site, &ctx) {
                        if target != caller {
                            bound.push((index, target, callee.to_owned(), TYPE_CALL));
                        }
                        continue;
                    }
                }
            }
            // the site of an out-of-class member definition the crate left open
            // because its lookup starts in a class (`unsupported_owner`); the site of
            // an in-class member definition whose lookup the crate does not do
            // (the crate's own lookup from the class's namespace failed too: `missing_definition`, …, of a proven class)
            // a `using_lookup` site of an out-of-class member whose class scopes declare the
            // name: the class member lookup finds it before any namespace a using may bring
            // a qualified call `n::f(…)` from a member of a class whose scopes are not proven
            // (bases outside the repository): `n` names a member of the class itself or else is looked up from the
            // class's namespace (a base outside the repository declaring a nested `n` is not considered)
            let fallback_scope: Option<(String, HashSet<String>)> = (member_scope.is_none()
                && callee.contains("::")
                && !callee.trim_start().starts_with("::")
                && !callee.contains('.')
                && !callee.contains("->")
                && (reason == "unsupported_owner" || (in_class && INCLASS_REASONS.contains(&reason))))
                .then(|| {
                    let class = graph.get_node(owner_class?).ok()?;
                    let name = plain_name(class.properties.get_string("name")?);
                    let names: HashSet<String> =
                        class.properties.get_string_list_compat("cpp_member_names").unwrap_or_default().into_iter().collect();
                    Some((target_namespace(&name).to_owned(), names))
                })
                .flatten();
            // an unqualified call from a class whose only unproven bases are library classes that have
            // no member of that name goes on to the namespaces
            let foreign_scope = (member_scope.is_none()
                && fallback_scope.is_none()
                && !callee.contains("::") && !callee.contains('.') && !callee.contains("->")
                && (reason == "unsupported_owner" || (in_class && INCLASS_REASONS.contains(&reason))))
                .then(|| members.library_based_scope(graph, owner_class?, plain_name(callee).as_str()))
                .flatten();
            let member_scope: Option<&(String, HashSet<String>)> = member_scope.as_ref().or(fallback_scope.as_ref()).or(foreign_scope.as_ref());
            let member_site = member_scope.is_some()
                && if in_class {
                    INCLASS_REASONS.contains(&reason) || CROSS_FILE_REASONS.contains(&reason)
                } else {
                    reason == "unsupported_owner"
                        || (reason == "using_lookup"
                            && !callee.contains("::")
                            && member_scope.as_ref().is_some_and(|(_, names)| names.contains(plain_name(callee).as_str())))
                };
            if !(member_site || CROSS_FILE_REASONS.contains(&reason))
                || callee.contains('.') || callee.contains("->")
                || (!member_site && !instantiated && !qualified_there && site["isDirect"].as_bool() == Some(false))
            {
                continue;
            }
            // (the members of a class template come first and are not known here)
            if instantiated && !member_site && (owner_class.is_some() || p.get_string("parent_class").is_some()) {
                continue;
            }
            let line = site["line"].as_i64().unwrap_or(i64::MAX);
            let written = plain_name(callee);
            // a using-declaration of the name puts another entity in the overload set: unproven
            // unless the lookup through the namespace-scope usings decides it below (an
            // unqualified name, no block- or class-scope using blocking it)
            let leaf = written.rsplit("::").next().unwrap_or(&written).to_owned();
            let mut through_declarations = false;
            // (LOST-CPP-03: a qualified name is brought only by a using-declaration written in the namespace it names)
            let qualifier = target_namespace(&written);
            let brought = qualifier.is_empty() || visible.iter().any(|f| directive_index.declarations.get(f).into_iter().flatten().any(|(at, w, _)|
                w.rsplit("::").next() == Some(leaf.as_str()) && (at == qualifier || at.ends_with(&format!("::{qualifier}")))));
            if brought && visible.iter().any(|f| declared_usings.get(f).is_some_and(|names| names.contains(&leaf))) {
                if written.contains("::") || callee.trim_start().starts_with("::") || site["usingScopes"].as_str() == Some("other") {
                    continue;
                }
                through_declarations = true;
            }
            // CPP-04: `::a::f` is looked up in the global namespace only
            let mut level = if callee.trim_start().starts_with("::") { String::new() } else { scope.clone() };
            if member_site {
                let (namespace, names) = member_scope.as_ref().expect("member site");
                let global = callee.trim_start().starts_with("::");
                // a name the class scopes declare (a member, also of a base) wins over the namespaces: left open; a
                // using-directive of another visible file may add candidates in the namespaces: left open
                let first = written.split("::").next().unwrap_or(&written);
                if written.is_empty() {
                    continue;
                }
                // an unqualified name the class scopes declare binds the member
                // function of that name and arity (the class's or a base's), never a free function
                if !global && names.contains(first) {
                    if !written.contains("::") {
                        let arguments = site["arguments"].as_u64().map(|n| n as usize);
                        // same-arity overloads by argument types
                        let types = written_types();
                        if let Some(class) = owner_class {
                            match members.typed_target(graph, class, &written, arguments, types.as_deref(), false, ObjectCv::caller(&p)) {
                                Ok(Some(target)) => bound.push((index, target, callee.to_owned(), MEMBER_CALL)),
                                Err(why) => match dependent(class, &written) {
                                    Some(all) => builds.push((index, all, callee.to_owned(), "member")),
                                    None => reasons.push((index, why)),
                                },
                                _ => {}
                            }
                        }
                    }
                    continue;
                }
                level = if global { String::new() } else { namespace.clone() };
                // a directive whose scope does not hold the lookup brings nothing; before `::` it may hide
                // the namespace only when the one it nominates is not known (the others: see `qualifier` below)
                let blocked = !global && foreign_directive && match directive_index.nominated(&visible, &path, &level, line, first) {
                    None => false,
                    Some(None) => true,
                    Some(Some(_)) => !written.contains("::"),
                };
                if blocked && !(!written.contains("::") && matches!(walk(&level, &written, line), DirectiveWalk::Hits(_))) {
                    continue;
                }
            }
            // an unqualified name with resolved using-directives in force: one declaration found
            // by the lookup through the scopes and the nominated namespaces is the target, anything else stays open (a
            // `using_lookup` site only when the parser saw directives alone blocking it)
            // also through the namespace-scope using-declarations (`usingScopes`)
            // `using namespace n;` in a block, with `n` a namespace of the repository that declares nothing
            // of that name, brings no other candidate
            let harmless = !written.contains("::") && site["usingWritten"].as_array().is_some_and(|all| !all.is_empty() && all.iter().all(|w| {
                let Some(w) = w.as_str() else { return false };
                match resolve_namespace(&scope, w, &directive_index.namespaces) {
                    Some(n) => {
                        let key = format!("{n}::{written}");
                        !directive_index.functions.contains(&key) && !directive_index.others.contains(&key)
                            && !directive_index.directives.values().flatten().any(|(at, ..)| *at == n)
                    }
                    None => literal_namespace(w),
                }
            }));
            let directed = if !written.contains("::") && !callee.trim_start().starts_with("::")
                && (reason != "using_lookup"
                    || harmless
                    || site["usingDirectivesOnly"].as_bool() == Some(true)
                    || site["usingScopes"].as_str() == Some("namespace"))
            {
                match walk(&level, &written, line) {
                    DirectiveWalk::Hits(hits) => Some(hits),
                    _ => None,
                }
            } else {
                None
            };
            if directed.is_none() && through_declarations {
                continue;
            }
            if let Some(hits) = directed {
                let Some(qualified) = (match hits.as_slice() { [one] if !one.is_empty() => Some(one.clone()), _ => None }) else { continue };
                let definitions: Vec<NodeId> = free[&qualified]
                    .iter()
                    // (nor one of a header the file does not include)
                    .filter(|(_, f, _, definition, internal)| *definition && (*f == path || visible.contains(f) || !*internal && !is_header(f)))
                    .map(|(id, ..)| *id)
                    .collect();
                let definitions = own_definitions(graph, definitions, &path, &visible);
                // overloads found through a using are chosen by the arguments' types too
                let chosen = overload(&definitions, &qualified);
                if let Some((all, kind)) = chosen.is_none().then(|| several(&definitions)).flatten() {
                    builds.push((index, all, callee.to_owned(), kind));
                    continue;
                }
                let definitions = chosen.map_or(definitions, |one| vec![one]);
                let found = definitions.len();
                let definitions = settle(definitions, Some(&qualified));
                if found == 1 && definitions.is_empty() {
                    reasons.push((index, ARGUMENTS_REFUSED));
                }
                if per_build(graph, &definitions, &path) {
                    builds.push((index, definitions.clone(), callee.to_owned(), "cfg_alternative"));
                }
                if let [target] = definitions.as_slice() {
                    // (a function may call itself)
                    {
                        let resolver = match (member_site, in_class) {
                            (true, true) => INCLASS_CALL,
                            (true, false) => OOL_FREE_CALL,
                            _ => CROSS_FILE_CALL,
                        };
                        bound.push((index, *target, callee.to_owned(), resolver));
                    }
                }
                continue;
            }
            // `alias::rest` is `target::rest` in the namespace the alias names
            let mut written = written;
            if let Some((first, rest)) = written.split_once("::").filter(|_| !callee.trim_start().starts_with("::")) {
                // a block-scope namespace alias of the caller comes first
                let block = site["blockAlias"].as_str().map(|target| match resolve_namespace(&level, target, &directive_index.namespaces) {
                    Some(namespace) => AliasLookup::Namespace(namespace),
                    None => AliasLookup::Open,
                });
                match block.unwrap_or_else(|| directive_index.alias(&visible, &path, &level, first, line)) {
                    AliasLookup::None => {
                        // `n::rest` with `n` found through the using-directives in force
                        let seen = |namespace: &str| {
                            namespace_files.get(namespace).is_some_and(|files| files.iter().any(|f| visible.contains(f.as_str())))
                        };
                        match directive_index.qualifier(&visible, &path, &level, first, line, seen) {
                            AliasLookup::None => {}
                            AliasLookup::Open => continue,
                            AliasLookup::Namespace(target) if declared(&format!("{target}::{rest}"), line) => {
                                written = format!("{target}::{rest}");
                                level = String::new();
                            }
                            AliasLookup::Namespace(_) => {}
                        }
                    }
                    AliasLookup::Open => continue,
                    AliasLookup::Namespace(target) => {
                        written = format!("{target}::{rest}");
                        level = String::new();
                    }
                }
            }
            let mut qualified = None;
            loop {
                let key = if level.is_empty() { written.clone() } else { format!("{level}::{written}") };
                // (a variable or a type of that name in the same scope)
                if reason == "declaration_ambiguity" && directive_index.others.contains(&key) {
                    break;
                }
                if declared(&key, line) {
                    qualified = Some(key);
                    break;
                }
                // `fmt::format` of `namespace fmt { inline namespace v12 { … } }`
                if let Some(space) = key.rsplit_once("::").map(|(space, _)| space) {
                    let versions: Vec<&String> = leaves.get(key.rsplit("::").next().unwrap_or(&key)).into_iter().flatten()
                        .filter(|k| target_namespace(k).strip_prefix(space).and_then(|v| v.strip_prefix("::")).is_some_and(version_namespace) && declared(k, line)).collect();
                    if let [one] = versions[..] {
                        qualified = Some(one.clone());
                        break;
                    }
                }
                // CPP-15: a class, alias or variable of a nearer namespace ends the lookup of an unqualified name
                if level.is_empty() || !written.contains("::") && directive_index.others.contains(&key) {
                    break;
                }
                level = level.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
            }
            // a `using_lookup` site with a candidate in an enclosing scope stays open (the
            // directive's namespace is not recorded, an ambiguity cannot be excluded); only a name the directive alone
            // can provide is bound
            if reason == "using_lookup" && qualified.is_some() && !harmless {
                continue;
            }
            if qualified.is_none() && (directive || site["usingWritten"].as_array().is_some_and(|all| !all.is_empty())) && !written.contains("::") && !member_site {
                let names: Vec<&String> = leaves.get(&written).into_iter().flatten().filter(|k| declared(k, line)).collect();
                // CPP-16: only a function of a namespace some directive in force can nominate
                if let [one] = names.iter().copied().filter(|k| directive_index.may_nominate(&visible, &path, target_namespace(k))
                    || site["usingWritten"].as_array().is_some_and(|all| all.iter().filter_map(Value::as_str).any(|w| directive_index.may_name(w, k))))
                    .collect::<Vec<_>>().as_slice() {
                    qualified = Some((*one).clone());
                }
            }
            let Some(qualified) = qualified else {
                // (a using-directive in force may bring another candidate)
                if let ([target], false) = (&settle(Vec::new(), None)[..], directive || foreign_directive || reason == "using_lookup") {
                    let target = *target;
                    if target != caller && !member_site {
                        bound.push((index, target, callee.to_owned(), CROSS_FILE_CALL));
                    }
                }
                continue;
            };
            let definitions: Vec<NodeId> = free[&qualified]
                .iter()
                // (nor one of a header the file does not include)
                    .filter(|(_, f, _, definition, internal)| *definition && (*f == path || visible.contains(f) || !*internal && !is_header(f)))
                .map(|(id, ..)| *id)
                .collect();
            let definitions = own_definitions(graph, definitions, &path, &visible);
            // `f<int>(x)` names a template; among overloads with templates each one declared must be
            // read in a definition, or another may be the better one
            let definitions = if callee.trim_end().ends_with('>') {
                definitions.into_iter().filter(|id| graph.get_node(*id).is_ok_and(|n| n.properties.contains_key("cpp_template_signature"))).collect()
            } else {
                definitions
            };
            if reason == "overloaded_template" && !callee.trim_end().ends_with('>') {
                let signature = |id: &NodeId| graph.get_node(*id).ok().map(|n| (n.properties.get_string("cpp_parameter_signature").map(str::to_owned),
                    n.properties.get_string("cpp_template_signature").map(str::to_owned)));
                let known: HashSet<_> = definitions.iter().map(signature).collect();
                if free[&qualified].iter().any(|(id, f, ..)| visible.contains(f) && !known.contains(&signature(id))) {
                    continue;
                }
            }
            // overloads chosen by the arguments' types
            let chosen = overload(&definitions, &qualified);
            if let Some((all, kind)) = chosen.is_none().then(|| several(&definitions)).flatten() {
                builds.push((index, all, callee.to_owned(), kind));
                continue;
            }
            let definitions = chosen.map_or(definitions, |one| vec![one]);
            let found = definitions.len();
            let definitions = settle(definitions, Some(&qualified));
            if found == 1 && definitions.is_empty() {
                reasons.push((index, ARGUMENTS_REFUSED));
            }
            if per_build(graph, &definitions, &path) {
                builds.push((index, definitions.clone(), callee.to_owned(), "cfg_alternative"));
            }
            if let [target] = definitions.as_slice() {
                {
                    let resolver = match (member_site, in_class) {
                        (true, true) => INCLASS_CALL,
                        (true, false) => OOL_FREE_CALL,
                        _ => CROSS_FILE_CALL,
                    };
                    bound.push((index, *target, callee.to_owned(), resolver));
                }
            }
        }
        // what the plain reading leaves open, with the template arguments, the operators and the overloads of the language
        let class_start = owner_class.and_then(|c| graph.get_node(c).ok()).and_then(|n| n.properties.get_string("name").map(plain_name)).unwrap_or_else(|| scope.clone());
        // `TEST_F(ParserTest, Rules) { … }`: the body of a member of a class derived from the fixture
        let fixture = p.get_string("signature").filter(|_| owner_class.is_none()).and_then(|s| {
            let (macro_name, rest) = s.trim().split_once('(')?;
            // (`TEST_CASE_METHOD(Fixture, "title") { … }` of Catch2 and doctest)
            template_instances::FIXTURES.contains(&macro_name.trim()).then(|| rest.split([',', ')']).next().unwrap_or("").trim().to_owned())
        }).filter(|name| !name.is_empty()).and_then(|name| {
            let ctx = receiver_expr::TypeContext {
                class: None, start: &scope, visible: &visible, path: &path, line: i64::MAX, begin: p.get_int("line_start").unwrap_or(0), cv: ObjectCv::Unknown, directives: &directive_index,
            };
            members.resolve_type_at(&name, &scope, &ctx).map(|(id, _)| id)
        });
        // `x.get<int>()` calls no function that is not a template
        bound.retain(|(_, target, callee, _)| !callee.trim_end().ends_with('>') || graph.get_node(*target).is_ok_and(|n| {
            let q = &n.properties;
            let leaf = |t: &str| plain_name(t).rsplit("::").next().unwrap_or("").to_owned();
            n.node_type != NodeType::Function || !q.get_string_list_compat("cpp_template_parameters").unwrap_or_default().is_empty() || q.contains_key("cpp_template_signature")
                || leaf(q.get_string("name").unwrap_or("")) == q.get_string("parent_class").map(leaf).unwrap_or_default() || members.owner_of.get(target).is_some_and(|c| members.class_names.get(c).map(|c| leaf(c)) == q.get_string("name").map(leaf))
                || leaf(q.get_string("name").unwrap_or("")) != template_instances::called_name(callee)
        }));
        let decided: HashMap<usize, NodeId> = bound.iter().map(|(i, target, ..)| (*i, *target)).collect();
        let several: HashSet<usize> = builds.iter().map(|(i, ..)| *i).collect();
        // a function chosen among overloads by their plain types is chosen again by the rules of the language
        let overloaded = |target: NodeId| -> bool {
            let of = |id: NodeId| graph.get_node(id).ok().map(|n| plain_name(n.properties.get_string("qualified_name").or_else(|| n.properties.get_string("name")).unwrap_or("")));
            let Some(name) = of(target) else { return false };
            let leaf = name.rsplit("::").next().unwrap_or(&name).to_owned();
            match owners.get(&target).or_else(|| inclass.get(&target)).or_else(|| members.owner_of.get(&target)) {
                Some(class) => members.functions.get(class).into_iter().flatten().filter(|id| of(**id).is_some_and(|n| n.rsplit("::").next() == Some(leaf.as_str()))).count() > 1,
                None => members.free_functions.get(&name).is_some_and(|all| all.len() > 1),
            }
        };
        for (index, site) in sites.iter().enumerate().filter(|(i, _)| !several.contains(i)) {
            let before = decided.get(&index).copied();
            if before.is_some_and(|target| site["arguments"].as_u64().unwrap_or(0) == 0 || !overloaded(target)) {
                continue;
            }
            let reason = site["lambdaReason"].as_str().or_else(|| site["reason"].as_str()).unwrap_or("");
            let member = matches!(reason, "indirect_expression" | "deferred_body") && site.get("receiverExpr").is_some();
            let hidden = macro_hides(&members, &path, p.get_int("line_start").unwrap_or(0), site);
            if !member && !B421_FREE_REASONS.contains(&reason) && !(reason == "shadowed_binding" && site["blockCallee"].is_string()) && !(fixture.is_some() && reason == "macro_or_constructor_context") || reasons.iter().any(|(i, why)| *i == index && matches!(*why, "const_conflict" | "unsupported_receiver_cv" | "unsupported_member_qualifiers")) {
                continue;
            }
            // `template <class A> A make() { return A(); }`: a parameter of the caller, whatever class has its name
            let head = site["callee"].as_str().unwrap_or("").trim().split([':', '<', '(', '.', '-']).next().unwrap_or("").trim().to_owned();
            if !member && p.get_string_list_compat("cpp_template_parameters").unwrap_or_default().iter().any(|t| t.split('|').nth(1).is_some_and(|name| name.trim_end_matches("...") == head)) {
                continue;
            }
            // `{ using namespace Gpu; clash(2); }`: a function of that name there and another outside
            if !member && site["usingScopes"] == "other" && site["callee"].as_str().is_some_and(|c| c.trim() == head)
                && site["usingWritten"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|written| levels(&class_start).into_iter()
                    .any(|level| members.free_functions.contains_key(&if level.is_empty() { format!("{written}::{head}") } else { format!("{level}::{written}::{head}") }))) {
                continue;
            }
            let ctx = receiver_expr::TypeContext {
                class: owner_class.or(fixture), start: &class_start, visible: &visible, path: &path, line: site["line"].as_i64().unwrap_or(i64::MAX),
                begin: p.get_int("line_start").unwrap_or(0), cv: if fixture.is_some() { ObjectCv::Plain } else { ObjectCv::caller(&p) }, directives: &directive_index,
            };
            let reader = ctx.reader(&members, graph);
            if let Some((macro_value, written)) = hidden {
                let of = |e: &Value| reader.eval(e, 0).map(|v| v.t);
                if of(&macro_value).is_none() || of(&macro_value) != of(&written) {
                    reasons.push((index, ARGUMENTS_REFUSED));
                    continue;
                }
            }
            let packed = site["arguments"].is_null() && site["argumentsBeforePack"].is_u64();
            let found = if packed { reader.packed_targets(site, member) } else if member { reader.member_target(site) } else { reader.free_target(site) };
            let mut dispatch = packed;
            let found = found.filter(|all| !all.is_empty()).or_else(|| {
                if before.is_some() || member || packed {
                    return None;
                }
                dispatch = true;
                reader.dependent_targets(site, &units.closure(&path)).filter(|all| (1..=32).contains(&all.len()))
            });
            let (Some(targets), Some(callee)) = (found, site["callee"].as_str()) else { continue };
            if let Some(before) = before {
                if targets.contains(&before) || targets.len() != 1 {
                    continue;
                }
                bound.retain(|(i, ..)| *i != index);
            }
            reasons.retain(|(i, _)| *i != index);
            // (what the pass over free functions checks again is a free function named as it is called)
            let of_class = targets.iter().all(|t| graph.get_node(*t).is_ok_and(|n| n.node_type != NodeType::Function || n.properties.contains_key("parent_class")))
                || targets.iter().all(|t| members.is_member(graph, *t));
            let callee = site["blockUsing"].as_str().unwrap_or(callee);
            match targets[..] {
                [target] => bound.push((index, target, callee.to_owned(), match (member, of_class) {
                    (true, _) => EXPR_RECEIVER,
                    (false, true) if graph.get_node(target).is_ok_and(|n| n.node_type == NodeType::Function) => MEMBER_CALL,
                    (false, true) => TYPE_CALL,
                    _ => CROSS_FILE_CALL,
                })),
                _ => builds.push((index, targets, callee.to_owned(), if !dispatch { "cfg_alternative" } else if of_class && !member { "member" } else { "dispatch" })),
            }
        }
        // a header calls what it includes or declares; a function of a source file that includes it is none of it
        if is_header(&path) {
            let own = units.closure(&path);
            let reached = |index: usize, target: &NodeId| -> bool {
                let Ok(node) = graph.get_node(*target) else { return true };
                let q = &node.properties;
                let there = q.get_string("path").unwrap_or("");
                if node.node_type != NodeType::Function || is_header(there) || own.contains(there) || q.contains_key("parent_class") || members.is_member(graph, *target) || owners.contains_key(target) {
                    return true;
                }
                // (the name as another file has it: `Utils::f` after `using namespace lib;`; `State::start`, a member of a class)
                let name = plain_name(q.get_string("qualified_name").or_else(|| q.get_string("name")).unwrap_or(""));
                let (space, leaf) = name.rsplit_once("::").unwrap_or(("", &name));
                !space.is_empty() && !directive_index.declares_namespace(space)
                    // (a call that depends on a parameter also reaches what the namespaces of its arguments declare in other headers)
                    || sites[index]["dependent"] == true && free.get(&name).into_iter().flatten().any(|(id, f, ..)| id != target && is_header(f) && visible.contains(f))
                    || leaves.get(leaf).into_iter().flatten().any(|key| free.get(key).into_iter().flatten().any(|(id, f, ..)| id != target && own.contains(f)))
            };
            bound.retain(|(index, target, ..)| reached(*index, target));
            for (index, all, ..) in &mut builds {
                let index = *index;
                all.retain(|t| reached(index, t));
            }
            builds.retain(|(_, all, ..)| !all.is_empty());
        }
        if bound.is_empty() && reasons.is_empty() && builds.is_empty() {
            continue;
        }
        let mut sites = sites;
        for (index, why) in &reasons {
            sites[*index]["memberReason"] = json!(why);
        }
        let original = json!({
            "sites": raw,
            "calls": p.get_string_list_compat("unresolved_calls"),
            "count": p.get_int("unresolved_count"),
        });
        let taken: HashSet<usize> = bound.iter().map(|(index, ..)| *index).chain(builds.iter().map(|(index, ..)| *index)).collect();
        let remaining: Vec<Value> = sites.iter().enumerate().filter(|(i, _)| !taken.contains(i)).map(|(_, s)| s.clone()).collect();
        let names: HashSet<&str> = remaining.iter().filter_map(|s| s["callee"].as_str()).collect();
        let calls: Vec<String> = p.get_string_list_compat("unresolved_calls").unwrap_or_default().into_iter().filter(|c| names.contains(c.as_str())).collect();
        let props = p
            .clone()
            .with(CROSS_FILE_ORIGINAL, original.to_string())
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap_or_default())
            .with("unresolved_calls", calls)
            .with("unresolved_count", remaining.len() as i64);
        let _ = graph.update_node_properties(caller, props);
        let bound = bound.into_iter().map(|(index, target, callee, resolver)| (index, target, callee, resolver, 1, ""))
            .chain(builds.into_iter().flat_map(|(index, targets, callee, kind)| {
                let count = targets.len();
                // (the overloads of a member an unqualified name reaches are members, not functions of a namespace)
                let (resolver, kind) = if kind == "member" { (MEMBER_CALL, "dispatch") } else { (CROSS_FILE_CALL, kind) };
                targets.into_iter().map(move |target| (index, target, callee.clone(), resolver, count, kind)).collect::<Vec<_>>()
            })).collect::<Vec<_>>();
        for (index, target, callee, resolver, alternatives, kind) in bound {
            let site = &sites[index];
            let mut edge = codegraph::PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", resolver)
                .with("resolved_by", resolver)
                .with("binding", callee)
                .with("is_direct", "true");
            for (from, to) in [("line", "call_site_line"), ("startByte", "call_site_start_byte"), ("endByte", "call_site_end_byte"),
                ("endLine", "call_site_end_line"), ("column", "call_site_column"), ("endColumn", "call_site_end_column")] {
                if let Some(value) = site[from].as_i64() {
                    edge = edge.with(to, value);
                }
            }
            // a call of a chain spanning lines is at the line of the member's name
            if let Some(line) = site["nameLine"].as_i64().filter(|_| resolver == EXPR_RECEIVER) {
                edge = edge.with("call_site_line", line);
            }
            if let Some(id) = site["callSiteId"].as_str() {
                edge = edge.with("call_site_id", id.to_owned());
            }
            if alternatives > 1 {
                edge = super::type_flow::alternative_props(edge, kind, alternatives);
            }
            let _ = graph.add_edge(caller, target, EdgeType::Calls, edge);
        }
    }
    template_instances::resolve(graph, &template_instances::Context { members: &members, directives: &directive_index, owners: &owners, inclass: &inclass }, &mut units);
}

/// the receiver of the call is a name that a macro declares where the call is, and that the parser found
/// declared elsewhere: which of the two is nearer is not known. The two, when they are different expressions: the call means one thing when
/// they are of one type.
fn macro_hides(members: &Members, path: &str, begin: i64, site: &Value) -> Option<(Value, Value)> {
    let locals = members.macro_locals.get(path)?;
    let (callee, line) = (site["callee"].as_str()?, site["line"].as_i64()?);
    if !site["receiverExpr"].is_object() {
        return None;
    }
    let name: String = callee.trim().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if !callee.trim()[name.len()..].trim_start().starts_with(['.', '-']) {
        return None;
    }
    let mut root = &site["receiverExpr"];
    while root["e"].is_object() {
        root = &root["e"];
    }
    if root["k"] == "member" && root["name"] == name.as_str() {
        return None;
    }
    let local = locals.iter().filter(|l| l.name == name && l.lines.0 >= begin && l.lines.0 <= line && line <= l.lines.1).max_by_key(|l| l.lines.0)?;
    Some((local.value.clone(), root.clone()))
}

/// a program has one definition of a function: the one the translation unit sees, not another of the same
/// parameters in a source file built instead of it (`linux/uptime.cpp`, `bsd/uptime.cpp`).
fn own_definitions(graph: &CodeGraph, definitions: Vec<NodeId>, path: &str, visible: &HashSet<String>) -> Vec<NodeId> {
    let of = |id: &NodeId| graph.get_node(*id).ok().map(|n| {
        let file = n.properties.get_string("path").unwrap_or("");
        (file == path || visible.contains(file), n.properties.get_string("cpp_parameter_signature").map(str::to_owned))
    });
    let seen: HashSet<String> = definitions.iter().filter_map(of).filter(|(own, _)| *own).filter_map(|(_, signature)| signature).collect();
    definitions.into_iter().filter(|id| of(id).is_none_or(|(own, signature)| own || signature.is_none_or(|s| !seen.contains(&s)))).collect()
}

/// several definitions in branches that exclude each other (`#ifdef _WIN32 … #else …`): each is the
/// function of the configurations that have it.
/// likewise the definitions of one declaration in different source files (`store_linux.cpp`, `store_windows.cpp`), none
/// of them the caller's.
fn per_build(graph: &CodeGraph, definitions: &[NodeId], path: &str) -> bool {
    let nodes: Vec<&codegraph::Node> = definitions.iter().filter_map(|id| graph.get_node(*id).ok()).collect();
    let branches: Vec<Option<Value>> = nodes.iter().map(|n| serde_json::from_str(n.properties.get_string("cpp_branches")?).ok()).collect();
    // (also `store_linux.cpp` with one for each library, and `store_windows.cpp`)
    let place = |i: usize| (nodes[i].properties.get_string("path"), nodes[i].properties.get_string("cpp_parameter_signature"));
    let sources = nodes.iter().all(|n| n.properties.get_string("path").is_some_and(|f| !is_header(f) && f != path) && !n.properties.contains_key("cpp_template_signature"));
    nodes.len() == definitions.len() && nodes.len() > 1 && (0..nodes.len()).all(|i| (i + 1..nodes.len()).all(|j| {
        matches!((&branches[i], &branches[j]), (Some(a), Some(b)) if super::c_bindings::exclusive(a, b))
            || sources && place(i).0 != place(j).0 && place(i).1.is_some() && place(i).1 == place(j).1
    }))
}

const CROSS_FILE_BASE: &str = "cpp_cross_file_base_v1";

/// `Extends` for the bases a class's file does not declare (`cpp_unresolved_bases`),
/// looked up among the C++ classes of the files visible through `#include`, from the class's lexical namespace
/// outwards; a simple name not found so goes through a using-directive in force only when one visible class has
/// it. Unique definition only; recomputed on every pass.
fn cross_file_bases(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Extends && e.properties.get_string("resolver") == Some(CROSS_FILE_BASE))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    // C++ classes carry no `language`: they are the classes of the C++ files
    let cpp_files: HashSet<String> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("cpp"))
        .filter_map(|(_, n)| n.properties.get_string("path").map(str::to_owned))
        .collect();
    let is_cpp_class = |n: &codegraph::Node| {
        n.node_type == NodeType::Class && n.properties.get_string("path").is_some_and(|p| cpp_files.contains(p))
    };
    let pending: Vec<(NodeId, String, String, Vec<String>)> = graph
        .iter_nodes()
        .filter(|(_, n)| is_cpp_class(n))
        .filter_map(|(id, n)| {
            let bases = n.properties.get_string_list_compat("cpp_unresolved_bases")?;
            Some((id, n.properties.get_string("path")?.to_owned(), plain_name(n.properties.get_string("name")?), bases))
        })
        .collect();
    if pending.is_empty() {
        return;
    }
    // C++ class definitions by plain qualified name, with their file
    let mut classes: HashMap<String, Vec<(NodeId, String, bool)>> = HashMap::new();
    let mut usings: HashMap<String, bool> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        if is_cpp_class(n) {
            let (Some(name), Some(path)) = (p.get_string("name"), p.get_string("path")) else { continue };
            // a definition has a body (`body_prefix`); `class X;` has none
            let body = p.get_string("body_prefix").is_some();
            classes.entry(plain_name(name)).or_default().push((id, path.to_owned(), body));
        }
        if let Some(path) = unit_file(n) {
            let directive = p
                .get_string_list_compat(EXPORTED_USINGS)
                .unwrap_or_default()
                .iter()
                .any(|u| u.split('|').nth(1) == Some("*"));
            *usings.entry(path.to_owned()).or_default() |= directive;
        }
    }
    let mut units = TranslationUnits::new(graph);
    let mut edges = Vec::new();
    for (child, path, name, bases) in pending {
        let visible = units.visible(&path).unwrap_or_else(|| units.closure(&path));
        let unique = |found: &[(NodeId, String, bool)]| -> Option<Option<NodeId>> {
            let seen: Vec<&(NodeId, String, bool)> = found.iter().filter(|(_, f, _)| visible.contains(f)).collect();
            if seen.is_empty() {
                return None;
            }
            let defined: Vec<NodeId> = seen.iter().filter(|(_, _, body)| *body).map(|(id, _, _)| *id).collect();
            Some(match defined.as_slice() {
                [one] => Some(*one),
                _ => None, // several definitions, or forward declarations only: decided, no edge
            })
        };
        for written in bases {
            let base = plain_name(&written);
            if base.is_empty() {
                continue;
            }
            let mut scope = target_namespace(&name).to_owned();
            let mut decided: Option<Option<NodeId>> = None;
            loop {
                let candidate = if scope.is_empty() { base.clone() } else { format!("{scope}::{base}") };
                if let Some(found) = classes.get(&candidate).and_then(|found| unique(found)) {
                    decided = Some(found);
                    break;
                }
                if scope.is_empty() {
                    break;
                }
                scope = scope.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
            }
            if decided.is_none() && !base.contains("::") && visible.iter().any(|f| usings.get(f).copied().unwrap_or(false)) {
                let suffix = format!("::{base}");
                let leaf: Vec<(NodeId, String, bool)> = classes
                    .iter()
                    .filter(|(qualified, _)| qualified.ends_with(&suffix))
                    .flat_map(|(_, found)| found.iter().cloned())
                    .filter(|(_, f, body)| *body && visible.contains(f))
                    .collect();
                if let [(one, _, _)] = leaf.as_slice() {
                    decided = Some(Some(*one));
                }
            }
            if let Some(Some(target)) = decided {
                if target != child {
                    edges.push((child, target, written));
                }
            }
        }
    }
    for (from, to, written) in edges {
        let exists = graph.get_edges_between(from, to).is_ok_and(|ids| {
            ids.iter().any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Extends))
        });
        if !exists {
            let props = codegraph::PropertyMap::new()
                .with("resolver", CROSS_FILE_BASE)
                .with("resolved_by", CROSS_FILE_BASE)
                .with("resolution_status", "resolved_static")
                .with("binding", written);
            let _ = graph.add_edge(from, to, EdgeType::Extends, props);
        }
    }
}

/// the prefix a node received from the namespaces opened by macros, and the JSON of the
/// properties it had before (`null`: absent). a `CodeFile` whose exported usings were
/// requalified has the prefix `*`.
const MACRO_NAMESPACE: &str = "cpp_macro_namespace";
const MACRO_ORIGINAL: &str = "cpp_macro_original";
const REQUALIFIED: [&str; 4] = ["name", "qualified_name", "parent_class", "lexical_scope"];
const EXPORTED_USINGS: &str = "cpp_exported_usings";
const USING_DIRECTIVES: &str = "cpp_using_directives";
const USING_DECLARATIONS: &str = "cpp_using_declarations";
const NAMESPACE_NAMES: &str = "cpp_namespace_names";
/// `namespace|alias|target|line` of the file- and namespace-scope namespace aliases
const NAMESPACE_ALIASES: &str = "cpp_namespace_aliases";

/// the namespace-scope using-directives of the C++ files and what the namespaces declare.
pub(crate) struct DirectiveIndex {
    /// per file: (enclosing namespace, nominated as written, line)
    directives: HashMap<String, Vec<(String, String, i64)>>,
    /// the repository's namespaces (every enclosing namespace of a declared name or of a directive)
    namespaces: HashSet<String>,
    /// the namespaces the sources open
    opened: HashSet<String>,
    /// qualified names of the free functions (declarations and definitions)
    functions: HashSet<String>,
    /// qualified names of everything else declared at namespace scope (classes, aliases, variables)
    others: HashSet<String>,
    /// per file: (enclosing namespace, alias, target as written, line)
    aliases: HashMap<String, Vec<(String, String, String, i64)>>,
    /// per file: (enclosing namespace, declared name as written, line)
    declarations: HashMap<String, Vec<(String, String, i64)>>,
    /// `namespace lib { using std::pair; }`: (`lib`, `pair`) -> (file, `std::pair`)
    pub(crate) reexports: HashMap<(String, String), Vec<(String, String)>>,
}

/// the namespace a qualified call's first segment names through a namespace alias.
pub(crate) enum AliasLookup {
    /// no alias of that name in force: the lookup without aliases applies
    None,
    /// an alias whose target is not a repository namespace, several aliases, or a nearer namespace or class of that
    /// name: the site stays open
    Open,
    /// the repository namespace the alias names
    Namespace(String),
}

impl DirectiveIndex {
    /// what the using-declarations of the namespace `space` itself say `leaf` is, when they all say one thing.
    pub(crate) fn reexported(&self, visible: &HashSet<String>, space: &str, leaf: &str) -> Option<String> {
        let all = self.reexports.get(&(space.to_owned(), leaf.to_owned()))?;
        let mut seen = all.iter().filter(|(f, _)| visible.contains(f)).map(|(_, written)| written);
        let first = seen.next()?;
        seen.all(|w| w == first).then(|| first.clone())
    }

    pub(crate) fn new(graph: &CodeGraph) -> Self {
        let mut directives: HashMap<String, Vec<(String, String, i64)>> = HashMap::new();
        let mut aliases: HashMap<String, Vec<(String, String, String, i64)>> = HashMap::new();
        let mut declarations: HashMap<String, Vec<(String, String, i64)>> = HashMap::new();
        let (mut functions, mut others) = (HashSet::new(), HashSet::new());
        let mut opened: HashSet<String> = HashSet::new();
        let mut class_names: Vec<String> = Vec::new();
        for (_, n) in graph.iter_nodes() {
            let p = &n.properties;
            if let Some(path) = unit_file(n) {
                for d in p.get_string_list_compat(USING_DIRECTIVES).unwrap_or_default() {
                    let mut parts = d.splitn(3, '|');
                    if let (Some(scope), Some(nominated), Some(line)) = (parts.next(), parts.next(), parts.next().and_then(|l| l.parse::<i64>().ok())) {
                        directives.entry(path.to_owned()).or_default().push((scope.to_owned(), nominated.to_owned(), line));
                    }
                }
                for d in p.get_string_list_compat(USING_DECLARATIONS).unwrap_or_default() {
                    let mut parts = d.splitn(3, '|');
                    if let (Some(scope), Some(written), Some(line)) = (parts.next(), parts.next(), parts.next().and_then(|l| l.parse::<i64>().ok())) {
                        declarations.entry(path.to_owned()).or_default().push((scope.to_owned(), written.to_owned(), line));
                    }
                }
                opened.extend(p.get_string_list_compat("cpp_namespaces").unwrap_or_default());
                others.extend(p.get_string_list_compat(NAMESPACE_NAMES).unwrap_or_default().iter().map(|name| plain_name(name)));
                for a in p.get_string_list_compat(NAMESPACE_ALIASES).unwrap_or_default() {
                    let parts: Vec<&str> = a.splitn(4, '|').collect();
                    if let [scope, alias, target, line] = parts.as_slice() {
                        if let Ok(line) = line.parse::<i64>() {
                            aliases.entry(path.to_owned()).or_default().push(((*scope).to_owned(), (*alias).to_owned(), (*target).to_owned(), line));
                        }
                    }
                }
                continue;
            }
            // (a class node has no language; one alone in its namespace makes it one of the repository)
            if n.node_type == NodeType::Class && p.contains_key("cpp_member_lookup") && p.get_string("cpp_member_lookup") != Some("nested_class") {
                if let Some(name) = p.get_string("name") {
                    class_names.push(plain_name(name));
                }
            }
            if p.get_string("language") != Some("cpp") || p.get_string("parent_class").is_some() || p.get_bool("is_field") == Some(true) {
                continue;
            }
            let Some(name) = p.get_string("qualified_name").or_else(|| p.get_string("name")) else { continue };
            match n.node_type {
                NodeType::Function if p.get_bool("is_synthetic") != Some(true) => {
                    functions.insert(plain_name(name));
                }
                NodeType::Class | NodeType::Interface | NodeType::Type | NodeType::Variable => {
                    others.insert(plain_name(name));
                }
                _ => {}
            }
        }
        // function prototypes are among the namespace-scope declarations (a function and a variable never share a name
        // in one namespace)
        others.retain(|name| !functions.contains(name));
        let scopes: Vec<String> = directives.values().flatten().map(|(scope, ..)| scope.clone()).chain(declarations.values().flatten().map(|(scope, ..)| scope.clone())).collect();
        let mut namespaces: HashSet<String> = scopes.iter().filter(|s| !s.is_empty()).cloned().collect();
        for name in functions.iter().chain(others.iter()).chain(scopes.iter()).chain(class_names.iter()) {
            let mut rest = name.as_str();
            while let Some((outer, _)) = rest.rsplit_once("::") {
                namespaces.insert(outer.to_owned());
                rest = outer;
            }
        }
        let mut reexports: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
        for (path, (scope, written, _)) in declarations.iter().flat_map(|(path, all)| all.iter().map(move |d| (path, d))) {
            if let Some(leaf) = written.rsplit("::").next().filter(|_| !scope.is_empty()) {
                reexports.entry((scope.clone(), leaf.to_owned())).or_default().push((path.clone(), written.clone()));
            }
        }
        for all in reexports.values_mut() {
            all.sort();
        }
        DirectiveIndex { directives, namespaces, opened, functions, others, aliases, declarations, reexports }
    }

    /// A source opens a namespace `leaf` inside another.
    pub(crate) fn opens_inside(&self, leaf: &str) -> bool {
        self.opened.iter().any(|n| n.rsplit_once("::").is_some_and(|(_, last)| last == leaf))
    }

    /// The namespaces the using-directives of the file `path` nominate, one after the other.
    pub(crate) fn spaces_of(&self, path: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (scope, written, _) in self.directives.get(path).into_iter().flatten() {
            let within = out.iter().map(|outer| format!("{outer}::{written}")).find(|name| self.opened.contains(name));
            if let Some(found) = resolve_namespace(scope, written, &self.opened).or(within) {
                out.push(found);
            }
        }
        out
    }

    /// A source opens the namespace `name` (one opened by a macro is not known).
    pub(crate) fn declares_namespace(&self, name: &str) -> bool {
        self.opened.contains(name)
    }

    /// the namespace `first` names through the namespace aliases in force for a qualified lookup
    /// from namespace `start` at `line` of `path` (the other visible files' aliases, the file's own before the line).
    pub(crate) fn alias(&self, visible: &HashSet<String>, path: &str, start: &str, first: &str, line: i64) -> AliasLookup {
        let mut files: Vec<&String> = visible.iter().filter(|f| f.as_str() != path).collect();
        files.sort();
        let mut in_force: Vec<&(String, String, String, i64)> =
            files.into_iter().flat_map(|f| self.aliases.get(f).into_iter().flatten()).collect();
        in_force.extend(self.aliases.get(path).into_iter().flatten().filter(|(_, _, _, l)| *l <= line));
        in_force.retain(|(scope, alias, ..)| alias == first && within(start, scope));
        let mut targets: Vec<(String, Option<String>)> =
            in_force.iter().map(|(scope, _, written, _)| (scope.clone(), resolve_namespace(scope, written, &self.namespaces))).collect();
        targets.sort();
        targets.dedup();
        let [(scope, target)] = targets.as_slice() else {
            return if targets.is_empty() { AliasLookup::None } else { AliasLookup::Open };
        };
        let Some(target) = target else { return AliasLookup::Open };
        // a namespace or class named `first` in a scope between the site and the alias hides the alias
        let mut level = start.to_owned();
        while level != *scope && !level.is_empty() {
            let key = format!("{level}::{first}");
            if self.namespaces.contains(&key) || self.others.contains(&key) {
                return AliasLookup::Open;
            }
            level = level.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
        }
        AliasLookup::Namespace(target.clone())
    }

    /// what the one alias `first` in force names when that is no namespace of the repository (`std::views`).
    pub(crate) fn outside_alias(&self, visible: &HashSet<String>, path: &str, start: &str, first: &str, line: i64) -> Option<String> {
        let mut found: Vec<&String> = visible.iter().filter(|f| f.as_str() != path).flat_map(|f| self.aliases.get(f).into_iter().flatten())
            .chain(self.aliases.get(path).into_iter().flatten().filter(|(_, _, _, l)| *l <= line))
            .filter(|(scope, alias, ..)| alias == first && within(start, scope)).map(|(_, _, written, _)| written).collect();
        found.sort();
        found.dedup();
        let [one] = found[..] else { return None };
        resolve_namespace(start, one, &self.namespaces).is_none().then(|| one.clone())
    }

    /// The namespaces nominated by the directives in force for a lookup from namespace `start` at `line` of `path`
    /// (the other visible files' directives, the file's own before the line), each with the namespace where its names
    /// appear. None: no directive in force; Some(None): one whose namespace is unknown or holds directives itself.
    pub(crate) fn nominated(&self, visible: &HashSet<String>, path: &str, start: &str, line: i64, leaf: &str) -> Option<Option<Vec<(String, String)>>> {
        let mut files: Vec<&String> = visible.iter().filter(|f| f.as_str() != path).collect();
        files.sort();
        let mut in_force: Vec<&(String, String, i64)> = files.into_iter().flat_map(|f| self.directives.get(f).into_iter().flatten()).collect();
        in_force.extend(self.directives.get(path).into_iter().flatten().filter(|(_, _, l)| *l < line));
        in_force.retain(|(scope, ..)| within(start, scope));
        if in_force.is_empty() {
            return None;
        }
        // the directives written in a nominated namespace itself (also in its anonymous
        // or inline namespaces, recorded under it) apply as if written where the first one is ([namespace.udir]/4);
        // those of the namespaces nested in it do not
        let mut visible_directives: Vec<&(String, String, i64)> = Vec::new();
        {
            let mut files: Vec<&String> = visible.iter().filter(|f| f.as_str() != path).collect();
            files.sort();
            visible_directives.extend(files.into_iter().flat_map(|f| self.directives.get(f).into_iter().flatten()));
            visible_directives.extend(self.directives.get(path).into_iter().flatten().filter(|(_, _, l)| *l < line));
        }
        let mut out: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue: Vec<(String, String, String)> =
            in_force.iter().map(|(scope, written, _)| (scope.clone(), scope.clone(), written.clone())).collect();
        while let Some((origin, from, written)) = queue.pop() {
            if literal_namespace(&written) {
                continue;
            }
            // `using namespace TagLib; using namespace ID3v2;`: a namespace of the one before
            let within_other = || in_force.iter().filter(|(_, other, _)| *other != written).filter_map(|(scope, other, _)| resolve_namespace(scope, other, &self.namespaces))
                .map(|outer| format!("{outer}::{written}")).find(|name| self.namespaces.contains(name));
            let Some(n) = resolve_namespace(&from, &written, &self.namespaces).filter(|n| self.declares_namespace(n)).or_else(within_other)
                .or_else(|| resolve_namespace(&from, &written, &self.namespaces)) else {
                // a namespace of a library: it brings a function the program calls by that name only
                // if the library has it, as for a call found through the arguments
                let first = written.trim_start_matches("::").split("::").next().unwrap_or("");
                // (nor one of the repository no function, type or variable is declared in)
                let foreign = !self.aliases.values().flatten().any(|(_, alias, ..)| alias == first);
                if foreign && !(first == "std" && (leaf.is_empty() || standard_function(leaf))) {
                    continue;
                }
                return Some(None);
            };
            if !seen.insert(n.clone()) {
                continue;
            }
            for (scope, nested, _) in &visible_directives {
                if *scope == n {
                    queue.push((origin.clone(), n.clone(), nested.clone()));
                }
            }
            out.push((common_namespace(&origin, &n), n));
        }
        Some(Some(out))
    }

    /// the using-declarations of `leaf` in force at `line` of `path` (the other visible
    /// files', the file's own before the line) whose scope holds the lookup from `start`: (scope, declared as written).
    pub(crate) fn declarations_of(&self, visible: &HashSet<String>, path: &str, start: &str, leaf: &str, line: i64) -> Vec<(String, String)> {
        let mut files: Vec<&String> = visible.iter().filter(|f| f.as_str() != path).collect();
        files.sort();
        let mut out: Vec<(String, String)> = files
            .into_iter()
            .flat_map(|f| self.declarations.get(f).into_iter().flatten())
            .chain(self.declarations.get(path).into_iter().flatten().filter(|(_, _, l)| *l < line))
            .filter(|(scope, written, _)| within(start, scope) && written.rsplit("::").next() == Some(leaf))
            .map(|(scope, written, _)| (scope.clone(), written.clone()))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// the function a using-declaration written in `scope` names (`a::f` with `a` a
    /// namespace looked up from `scope`), when it is a function of the repository.
    pub(crate) fn declared_function(&self, scope: &str, written: &str) -> Option<String> {
        let (namespace, leaf) = written.rsplit_once("::")?;
        let namespace = if namespace.is_empty() {
            String::new()
        } else if let Some(absolute) = namespace.strip_prefix("::") {
            self.namespaces.contains(absolute).then(|| absolute.to_owned())?
        } else {
            resolve_namespace(scope, namespace, &self.namespaces)?
        };
        let key = if namespace.is_empty() { leaf.to_owned() } else { format!("{namespace}::{leaf}") };
        self.functions.contains(&key).then_some(key)
    }

    /// the namespace the first segment `first` of a qualified call names in the lookup from
    /// `start` with the directives in force: the declarations of the first level that has any (the level's own
    /// namespace or class of that name, those of the namespaces the directives nominate there).
    /// `seen(namespace)`: the namespace is declared in a file the site sees.
    pub(crate) fn qualifier(&self, visible: &HashSet<String>, path: &str, start: &str, first: &str, line: i64, seen: impl Fn(&str) -> bool) -> AliasLookup {
        let nominated = match self.nominated(visible, path, start, line, first) {
            Some(Some(list)) if !list.is_empty() => list,
            _ => return AliasLookup::None,
        };
        let mut level = start.to_owned();
        loop {
            let mut hits: Vec<Option<String>> = Vec::new();
            let mut probe = |key: String| {
                if self.others.contains(&key) {
                    hits.push(None);
                } else if self.namespaces.contains(&key) && seen(&key) {
                    hits.push(Some(key));
                }
            };
            probe(if level.is_empty() { first.to_owned() } else { format!("{level}::{first}") });
            for (at, n) in &nominated {
                if *at == level {
                    probe(format!("{n}::{first}"));
                }
            }
            hits.sort();
            hits.dedup();
            if !hits.is_empty() {
                return match hits.as_slice() {
                    [Some(namespace)] => AliasLookup::Namespace(namespace.clone()),
                    _ => AliasLookup::Open,
                };
            }
            if level.is_empty() {
                return AliasLookup::None;
            }
            level = level.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
        }
    }

    /// A using-directive of a visible file may nominate the namespace `space`, by its written name or through an alias.
    pub(crate) fn may_nominate(&self, visible: &HashSet<String>, path: &str, space: &str) -> bool {
        visible.iter().map(String::as_str).chain([path]).any(|file| self.directives.get(file).into_iter().flatten().any(|(_, written, _)| {
            self.may_name(written, &format!("{space}::*"))
        }))
    }

    /// The text `written` of a using names the function `qualified`, or its namespace: as a suffix, or through an alias.
    pub(crate) fn may_name(&self, written: &str, qualified: &str) -> bool {
        let written = written.trim_start_matches("::");
        let space = target_namespace(qualified);
        let ends = |whole: &str| !whole.is_empty() && (whole == written || whole.ends_with(&format!("::{written}")));
        ends(space) || ends(qualified) || {
            let first = written.split("::").next().unwrap_or(written);
            self.aliases.values().flatten().any(|(_, alias, ..)| alias == first)
        }
    }

    /// A directive in force may bring a declaration of `leaf` into the lookup from `start` (one nominating an unknown
    /// namespace, or a namespace declaring the name).
    pub(crate) fn may_bring(&self, visible: &HashSet<String>, path: &str, start: &str, leaf: &str, line: i64) -> bool {
        match self.nominated(visible, path, start, line, leaf) {
            None => false,
            Some(None) => true,
            Some(Some(list)) => list.iter().any(|(_, n)| {
                let key = format!("{n}::{leaf}");
                self.functions.contains(&key) || self.others.contains(&key)
            }),
        }
    }
}

/// the outcome of an unqualified lookup through the using-directives in force.
enum DirectiveWalk {
    /// no directive in force: the lookup without directives applies
    None,
    /// a directive whose namespace is not known (outside the repository, an alias, one with directives of its own)
    Unresolved,
    /// the declarations of the first scope declaring the name (qualified function names; `""`: anything else)
    Hits(Vec<String>),
}

/// `std::literals`, `std::chrono_literals`, …: literal operators only, never named by a call.
/// (the same for the libraries that follow the name, `fmt::literals`)
fn literal_namespace(written: &str) -> bool {
    let plain = written.trim_start_matches("::");
    plain.contains("::") && (plain.ends_with("_literals") || plain.ends_with("::literals"))
}

/// the namespace `written` names from namespace `scope` (a namespace-name lookup outwards).
fn resolve_namespace(scope: &str, written: &str, namespaces: &HashSet<String>) -> Option<String> {
    if let Some(absolute) = written.strip_prefix("::") {
        return namespaces.contains(absolute).then(|| absolute.to_owned());
    }
    let mut level = scope.to_owned();
    loop {
        let candidate = if level.is_empty() { written.to_owned() } else { format!("{level}::{written}") };
        if namespaces.contains(&candidate) {
            return Some(candidate);
        }
        if level.is_empty() {
            return None;
        }
        level = level.rsplit_once("::").map_or(String::new(), |(outer, _)| outer.to_owned());
    }
}

/// the nearest namespace enclosing both (`""`: global).
fn common_namespace(a: &str, b: &str) -> String {
    a.split("::").zip(b.split("::")).take_while(|(x, y)| x == y && !x.is_empty()).map(|(x, _)| x).collect::<Vec<_>>().join("::")
}

/// the brace effect of a site's macro in the file's closure.
enum SiteEffect {
    /// not a macro of the repository, or a macro without braces
    None,
    /// `open:N` / `open:` / `close`
    Known(Vec<String>),
    /// several definitions with braces, a mixed replacement list, a definition another parser read
    Unknown,
}

/// A macro definition of the repository: file, brace effect, read by the C++ parser, function-like, parameters,
/// identifier value.
struct MacroDefinition {
    file: String,
    effect: Option<Vec<String>>,
    cpp: bool,
    function_like: bool,
    parameters: Vec<String>,
    identifier: Option<String>,
}

/// A site of `cpp_macro_sites`: name, line, depth, later branch, follows, arguments of an invocation, first line of the
/// declaration whose head holds it.
type Site = (String, usize, usize, bool, bool, Option<Vec<String>>, Option<usize>);

fn parse_site(entry: &str) -> Option<Site> {
    let mut parts = entry.splitn(6, '|');
    let name = parts.next()?.to_owned();
    let line = parts.next()?.parse().ok()?;
    let depth = parts.next()?.parse().ok()?;
    let later = parts.next()? == "1";
    let follows = parts.next() == Some("1");
    // `(a,b)` for an invocation (arguments hold no `|`), `hL` for a site in the head of a declaration
    let mut args = None;
    let mut head = None;
    for field in parts.next().unwrap_or("").split('|').filter(|f| !f.is_empty()) {
        if let Some(inner) = field.strip_prefix('(') {
            let inner = inner.trim_end_matches(')');
            args = Some(if inner.is_empty() { Vec::new() } else { inner.split(',').map(str::to_owned).collect() });
        } else if let Some(line) = field.strip_prefix('h') {
            head = line.parse().ok();
        }
    }
    Some((name, line, depth, later, follows, args, head))
}

/// the effect of a site in the file's closure (`closure`), parameters substituted,
/// namespace segments naming identifier-valued macros replaced, macro references checked.
fn site_effect(
    macros: &HashMap<String, Vec<MacroDefinition>>,
    closure: &HashSet<String>,
    name: &str,
    args: Option<&Vec<String>>,
) -> SiteEffect {
    let visible = |name: &str| -> Vec<&MacroDefinition> {
        macros.get(name).into_iter().flatten().filter(|d| closure.contains(&d.file)).collect()
    };
    let all = visible(name);
    // an object-like site sees the object-like definitions; an invocation sees every definition
    let candidates: Vec<&MacroDefinition> = match args {
        None => all.into_iter().filter(|d| !d.function_like).collect(),
        Some(_) => all,
    };
    let ops = match candidates[..] {
        [] => return SiteEffect::None,
        [definition] if definition.cpp => match &definition.effect {
            None => return SiteEffect::None,
            Some(ops) if ops.iter().any(|op| op == "unknown") => return SiteEffect::Unknown,
            // an object-like macro with braces followed by `( … )`: the parentheses are not its arguments
            Some(_) if args.is_some() && !definition.function_like => return SiteEffect::Unknown,
            Some(ops) => {
                if definition.function_like {
                    let Some(args) = args else { return SiteEffect::Unknown };
                    let named = definition.parameters.iter().filter(|p| !p.ends_with("...")).count();
                    let variadic = definition.parameters.len() != named;
                    // `NAME()` with one parameter: one empty argument
                    let count = if args.is_empty() && definition.parameters.len() == 1 { 1 } else { args.len() };
                    if (!variadic && count != named) || (variadic && count < named) {
                        return SiteEffect::Unknown;
                    }
                    let mut substituted = Vec::new();
                    for op in ops {
                        let Some(path) = op.strip_prefix("open:") else {
                            substituted.push(op.clone());
                            continue;
                        };
                        let mut segments = Vec::new();
                        for segment in path.split("::").filter(|s| !s.is_empty()) {
                            match segment.strip_prefix('#').and_then(|k| k.parse::<usize>().ok()) {
                                Some(k) => match args.get(k) {
                                    Some(arg) if !arg.is_empty() && arg != "?" => segments.push(arg.clone()),
                                    _ => return SiteEffect::Unknown,
                                },
                                None => segments.push(segment.to_owned()),
                            }
                        }
                        substituted.push(format!("open:{}", segments.join("::")));
                    }
                    substituted
                } else {
                    ops.clone()
                }
            }
        },
        _ if candidates.iter().all(|d| d.cpp && d.effect.is_none()) => return SiteEffect::None,
        _ => return SiteEffect::Unknown,
    };
    // namespace segments that are macros: identifier-valued with one agreeing value, else unknown
    let mut resolved = Vec::new();
    for op in ops {
        if let Some(reference) = op.strip_prefix("macro:") {
            // a reference to a macro defined in the closure without braces
            let definitions = visible(reference);
            if definitions.is_empty() || !definitions.iter().all(|d| d.cpp && d.effect.is_none()) {
                return SiteEffect::Unknown;
            }
            continue;
        }
        let Some(path) = op.strip_prefix("open:") else {
            resolved.push(op);
            continue;
        };
        let mut segments = Vec::new();
        for segment in path.split("::").filter(|s| !s.is_empty()) {
            let definitions = visible(segment);
            if definitions.is_empty() {
                segments.push(segment.to_owned());
                continue;
            }
            let values: HashSet<Option<&String>> = definitions
                .iter()
                .map(|d| (d.cpp && !d.function_like).then_some(d.identifier.as_ref()).flatten())
                .collect();
            match values.into_iter().collect::<Vec<_>>()[..] {
                [Some(value)] if visible(value).is_empty() => segments.push(value.clone()),
                _ => return SiteEffect::Unknown,
            }
        }
        resolved.push(format!("open:{}", segments.join("::")));
    }
    SiteEffect::Known(resolved)
}

/// the prefix in force for a declaration starting at line
/// `start`: after the sites before that line; if `start` is the line of a site, after it and the sites following it
/// token by token (the grammar reads a run of them as the head of the declaration); and after the later sites the
/// parse puts in the head of a declaration starting at `start` (`hL`: the declaration really starts after them).
fn prefix_at(transitions: &[Transition], start: usize) -> Option<&str> {
    let mut index = transitions.partition_point(|(site, ..)| *site < start);
    if transitions.get(index).is_some_and(|(site, ..)| *site == start) {
        while transitions.get(index + 1).is_some_and(|(_, _, follows, _)| *follows) {
            index += 1;
        }
        index += 1;
    }
    let mut last = index.checked_sub(1);
    for (i, (_, _, _, head)) in transitions.iter().enumerate().skip(index) {
        if *head == Some(start) {
            last = Some(i);
        }
    }
    last.map(|i| transitions[i].1.as_str())
}

/// A site of a requalified file: line, prefix in force after it, follows the previous site, head line.
type Transition = (usize, String, bool, Option<usize>);

/// `prefix::namespace` (the prefix alone for the global namespace).
fn prefixed_namespace(prefix: &str, namespace: &str) -> String {
    match (prefix.is_empty(), namespace.is_empty()) {
        (true, _) => namespace.to_owned(),
        (false, true) => prefix.to_owned(),
        (false, false) => format!("{prefix}::{namespace}"),
    }
}

/// the declarations of a C++ file between
/// invocations of macros opening and closing namespaces (`FMT_BEGIN_NAMESPACE` = `namespace fmt { inline namespace v12
/// {`; `BEGIN_NS(x)` = `namespace x {`) get the namespaces of the macros as a prefix,
/// when every macro invoked at a site of the file has a unique known definition in the file or the closure of its
/// `#include`s and the braces balance. the exported usings of the file get the prefix of
/// their line. Idempotent: every run starts from the names of the parse.
fn requalify_macro_namespaces(graph: &mut CodeGraph) {
    let previous: Vec<NodeId> =
        graph.iter_nodes().filter(|(_, n)| n.properties.contains_key(MACRO_NAMESPACE)).map(|(id, _)| id).collect();
    for id in previous {
        let Ok(node) = graph.get_node_mut(id) else { continue };
        let original: serde_json::Map<String, Value> =
            serde_json::from_str(node.properties.get_string(MACRO_ORIGINAL).unwrap_or("{}")).unwrap_or_default();
        let mut restored = codegraph::PropertyMap::new();
        for (key, value) in &original {
            match value {
                Value::String(text) => restored = restored.with(key.as_str(), text.clone()),
                // a list (the exported usings)
                Value::Array(items) => {
                    let list: Vec<String> = items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
                    restored = restored.with(key.as_str(), list);
                }
                _ => {
                    node.properties.remove(key);
                }
            }
        }
        node.properties.remove(MACRO_NAMESPACE);
        node.properties.remove(MACRO_ORIGINAL);
        // (the update persists the whole node, without the removed keys)
        let _ = graph.update_node_properties(id, restored);
    }
    // macro definitions by name
    let mut macros: HashMap<String, Vec<MacroDefinition>> = HashMap::new();
    for (_, n) in graph.iter_nodes() {
        let p = &n.properties;
        if n.node_type != NodeType::Generic || p.get_bool("is_macro") != Some(true) {
            continue;
        }
        let function_like = match p.get_string("macro_kind") {
            Some("object") => false,
            Some("function") => true,
            _ => continue,
        };
        let (Some(name), Some(path)) = (p.get_string("name"), p.get_string("path")) else { continue };
        macros.entry(name.to_owned()).or_default().push(MacroDefinition {
            file: path.to_owned(),
            effect: p.get_string_list_compat("cpp_brace_effect"),
            // a header another parser read, scanned as the C++ parser does
            cpp: p.get_string("language") == Some("cpp") || p.get_bool("cpp_macro_scanned") == Some(true),
            function_like,
            parameters: p.get_string_list_compat("parameters").unwrap_or_default(),
            identifier: p.get_string("cpp_macro_identifier").map(str::to_owned),
        });
    }
    let opens_named = |effect: &[String]| effect.iter().any(|op| op.strip_prefix("open:").is_some_and(|n| !n.is_empty()));
    // the C++ files invoking a macro some definition of which opens a named namespace
    let mut files: Vec<(String, Vec<Site>)> = Vec::new();
    for (_, n) in graph.iter_nodes() {
        let p = &n.properties;
        if n.node_type != NodeType::CodeFile || p.get_string("language") != Some("cpp") {
            continue;
        }
        let (Some(path), Some(entries)) = (p.get_string("path"), p.get_string_list_compat("cpp_macro_sites")) else {
            continue;
        };
        let sites: Vec<Site> = entries.iter().filter_map(|entry| parse_site(entry)).collect();
        let relevant = sites.iter().any(|(name, ..)| {
            macros.get(name).is_some_and(|defs| defs.iter().any(|d| d.effect.as_deref().is_some_and(opens_named)))
        });
        if relevant {
            files.push((path.to_owned(), sites));
        }
    }
    if files.is_empty() {
        return;
    }
    files.sort();
    let mut units = TranslationUnits::new(graph);
    // per file and site: (line, the prefix in force after it, the site follows the previous one, its head line)
    let mut regions: HashMap<String, Vec<Transition>> = HashMap::new();
    for (path, sites) in files {
        let closure = units.closure(&path);
        let effects: Vec<SiteEffect> =
            sites.iter().map(|(name, _, _, _, _, args, _)| site_effect(&macros, &closure, name, args.as_ref())).collect();
        if !effects.iter().any(|e| matches!(e, SiteEffect::Known(ops) if opens_named(ops))) {
            continue;
        }
        let mut stack: Vec<String> = Vec::new();
        let mut transitions: Vec<Transition> = Vec::new();
        let mut valid = true;
        'sites: for ((_, line, depth, later, follows, _, head), effect) in sites.iter().zip(&effects) {
            let ops = match effect {
                SiteEffect::None => {
                    let prefix = transitions.last().map(|(_, prefix, ..)| prefix.clone()).unwrap_or_default();
                    transitions.push((*line, prefix, *follows, *head));
                    continue;
                }
                SiteEffect::Unknown => {
                    valid = false;
                    break;
                }
                SiteEffect::Known(ops) => ops,
            };
            if *later {
                valid = false;
                break;
            }
            for op in ops {
                if let Some(name) = op.strip_prefix("open:") {
                    if !name.is_empty() && *depth != 0 {
                        valid = false;
                        break 'sites;
                    }
                    stack.push(name.to_owned());
                } else {
                    match stack.pop() {
                        Some(name) if name.is_empty() || *depth == 0 => {}
                        _ => {
                            valid = false;
                            break 'sites;
                        }
                    }
                }
            }
            let prefix = stack.iter().filter(|n| !n.is_empty()).cloned().collect::<Vec<_>>().join("::");
            transitions.push((*line, prefix, *follows, *head));
        }
        if valid && stack.is_empty() && transitions.iter().any(|(_, prefix, ..)| !prefix.is_empty()) {
            regions.insert(path, transitions);
        }
    }
    if regions.is_empty() {
        return;
    }
    let mut updates: Vec<(NodeId, String, codegraph::PropertyMap, serde_json::Map<String, Value>)> = Vec::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        // the exported usings of the file, each with the prefix of its line
        if n.node_type == NodeType::CodeFile {
            let (Some(path), Some(usings)) = (p.get_string("path"), p.get_string_list_compat(EXPORTED_USINGS)) else {
                continue;
            };
            let Some(transitions) = regions.get(path) else { continue };
            let mut changed = false;
            let mut requalified: Vec<String> = usings
                .iter()
                .map(|entry| {
                    let mut parts = entry.splitn(3, '|');
                    let (Some(namespace), Some(name), Some(line)) = (parts.next(), parts.next(), parts.next()) else {
                        return entry.clone();
                    };
                    let Ok(at) = line.parse::<usize>() else { return entry.clone() };
                    match prefix_at(transitions, at).filter(|prefix| !prefix.is_empty()) {
                        Some(prefix) => {
                            changed = true;
                            format!("{}|{name}|{line}", prefixed_namespace(prefix, namespace))
                        }
                        None => entry.clone(),
                    }
                })
                .collect();
            if changed {
                requalified.sort();
                requalified.dedup();
                let mut original = serde_json::Map::new();
                original.insert(EXPORTED_USINGS.to_owned(), Value::from(usings.clone()));
                updates.push((id, "*".to_owned(), codegraph::PropertyMap::new().with(EXPORTED_USINGS, requalified), original));
            }
            continue;
        }
        let (Some(path), Some(line)) = (p.get_string("path"), p.get_int("line_start")) else { continue };
        let Some(transitions) = regions.get(path) else { continue };
        let Some(prefix) = prefix_at(transitions, line as usize) else { continue };
        if prefix.is_empty() {
            continue;
        }
        let prefix = prefix.to_owned();
        let generic = match n.node_type {
            NodeType::Function | NodeType::Class | NodeType::Interface | NodeType::Variable | NodeType::Type => false,
            NodeType::Generic if p.get_bool("is_macro") != Some(true) => true,
            _ => continue,
        };
        let prefixed = |value: &str| format!("{prefix}::{value}");
        let mut changed = codegraph::PropertyMap::new();
        let mut original = serde_json::Map::new();
        let qualified = p.get_string("qualified_name");
        for key in REQUALIFIED {
            let value = p.get_string(key);
            let new = match key {
                "name" => value.filter(|name| {
                    !generic
                        && matches!(n.node_type, NodeType::Function | NodeType::Class | NodeType::Interface)
                        && p.get_bool("is_signature") != Some(true)
                        && qualified.is_none_or(|q| q == *name)
                }),
                "qualified_name" if generic => None,
                "lexical_scope" if value.is_none() => {
                    // a search-only declaration of the file scope (alias, prototype) gets the namespace of the macros
                    if !generic
                        && (matches!(n.node_type, NodeType::Type | NodeType::Variable) || p.get_bool("is_signature") == Some(true))
                    {
                        original.insert(key.to_owned(), Value::Null);
                        changed = changed.with(key, prefix.clone());
                    }
                    continue;
                }
                _ => value,
            };
            if let Some(value) = new {
                original.insert(key.to_owned(), Value::String(value.to_owned()));
                changed = changed.with(key, prefixed(value));
            }
        }
        if !original.is_empty() {
            updates.push((id, prefix.clone(), changed, original));
        }
    }
    for (id, prefix, changed, original) in updates {
        let changed = changed
            .with(MACRO_NAMESPACE, prefix)
            .with(MACRO_ORIGINAL, Value::Object(original).to_string());
        let _ = graph.update_node_properties(id, changed);
    }
}

/// `resolver` of the edges from an out-of-line member definition to its class and declaration.
const OUT_OF_LINE: &str = "cpp_out_of_line_v1";

/// a definition name `P::m` split at its last `::` outside template argument lists, whitespace
/// and a leading `::` removed: (`P` as written, `m`). None without a non-empty qualifier.
fn member_parts(name: &str) -> Option<(String, String)> {
    let name: String = name.split_whitespace().collect();
    let name = name.trim_start_matches("::");
    let bytes = name.as_bytes();
    let (mut depth, mut cut) = (0usize, None);
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                cut = Some(i);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    let cut = cut?;
    let (prefix, leaf) = (&name[..cut], &name[cut + 2..]);
    (!prefix.is_empty() && !leaf.is_empty()).then(|| (prefix.to_owned(), leaf.to_owned()))
}

/// every namespace-scope C++ definition `P::m` whose
/// `P` names exactly one class definition visible to its file (translation units; the repository for a
/// header no source reaches) gets `References` to that class and, when the class contains exactly one member `m`
/// (among several, exactly one with the same `cpp_parameter_signature`) and it is a
/// bodyless declaration, `Implements` to it. `= default` / `= delete` definitions are
/// candidates as definitions with a body. Idempotent: the previous run's edges are removed first.
fn link_out_of_line(graph: &mut CodeGraph) {
    let previous: Vec<codegraph::EdgeId> = graph
        .iter_edges()
        .filter(|(_, e)| e.properties.get_string("resolver") == Some(OUT_OF_LINE))
        .map(|(id, _)| id)
        .collect();
    for id in previous {
        let _ = graph.delete_edge(id);
    }
    let cpp_files: HashSet<String> = graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("cpp"))
        .filter_map(|(_, n)| n.properties.get_string("path").map(str::to_owned))
        .collect();
    // (definition, file, (prefix, leaf) of its name, its parameter signature)
    let mut definitions: Vec<(NodeId, String, (String, String), Option<String>)> = Vec::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        if n.node_type != NodeType::Function
            || p.get_string("language") != Some("cpp")
            || p.contains_key("parent_class")
            || p.get_bool("is_signature") == Some(true)
            || p.get_bool("is_synthetic") == Some(true)
            // `= default` / `= delete` define the member as a body does
            || !(p.contains_key("body_prefix") || p.contains_key("cpp_special_definition"))
        {
            continue;
        }
        let (Some(name), Some(path)) = (p.get_string("name"), p.get_string("path")) else { continue };
        if let Some(parts) = member_parts(name) {
            let signature = p.get_string("cpp_parameter_signature").map(str::to_owned);
            definitions.push((id, path.to_owned(), parts, signature));
        }
    }
    if definitions.is_empty() {
        return;
    }
    // class definitions of C++ files, by their name as written and (primary classes only) without arguments
    let mut written: HashMap<String, Vec<(NodeId, String)>> = HashMap::new();
    let mut primary: HashMap<String, Vec<(NodeId, String)>> = HashMap::new();
    for (id, n) in graph.iter_nodes() {
        let p = &n.properties;
        if n.node_type != NodeType::Class || !p.contains_key("body_prefix") {
            continue;
        }
        let (Some(name), Some(path)) = (p.get_string("name"), p.get_string("path")) else { continue };
        if !cpp_files.contains(path) {
            continue;
        }
        let name: String = name.split_whitespace().collect();
        let name = name.trim_start_matches("::").to_owned();
        if !name.contains('<') {
            primary.entry(name.clone()).or_default().push((id, path.to_owned()));
        }
        written.entry(name).or_default().push((id, path.to_owned()));
    }
    let classes: HashSet<NodeId> = written.values().flatten().map(|(id, _)| *id).collect();
    let mut contained: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for (_, e) in graph.iter_edges() {
        if e.edge_type == EdgeType::Contains && classes.contains(&e.source_id) {
            contained.entry(e.source_id).or_default().push(e.target_id);
        }
    }
    let mut units = TranslationUnits::new(graph);
    let mut edges: Vec<(NodeId, NodeId, EdgeType, &'static str)> = Vec::new();
    definitions.sort_by_key(|(id, ..)| *id);
    let directives = DirectiveIndex::new(graph);
    // the signatures each member name is defined with, as written and without qualifiers
    let mut defined: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
    for (_, path, parts, signature) in &definitions {
        if let Some(signature) = signature {
            defined.entry(parts.clone()).or_default().push((signature.clone(), path.clone()));
        }
    }
    for (definition, path, (prefix, leaf), signature) in definitions {
        let visible = units.visible(&path);
        let seen = |candidates: Option<&Vec<(NodeId, String)>>| -> Vec<NodeId> {
            let mut ids: Vec<NodeId> = candidates
                .into_iter()
                .flatten()
                .filter(|(_, file)| visible.as_ref().is_none_or(|files| files.contains(file)))
                .map(|(id, _)| *id)
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        let mut found = seen(written.get(&prefix));
        if found.is_empty() && prefix.contains('<') {
            found = seen(primary.get(&plain_name(&prefix)));
        }
        // `bool RootMove::done() {…}` after `using namespace Search;`: a class of the namespace
        if found.is_empty() {
            let around_file = if visible.is_none() { Some(units.closure(&path)) } else { None };
            if let Some(files) = visible.as_ref().or(around_file.as_ref()) {
                let line = graph.get_node(definition).ok().and_then(|n| n.properties.get_int("line_start")).unwrap_or(i64::MAX);
                // `int ID3v2::Tag::size() {…}` after `using namespace TagLib;`: the whole name in the namespace
                // (`ID3v2` is a namespace of it, not of the file)
                if let Some(Some(nominated)) = directives.nominated(files, &path, "", line, prefix.split("::").next().unwrap_or(&prefix)) {
                    let mut all: Vec<NodeId> = nominated.iter().flat_map(|(_, n)| seen(written.get(&format!("{n}::{prefix}")))).collect();
                    all.sort_unstable();
                    all.dedup();
                    found = all;
                }
                let mut around = prefix.as_str();
                while let Some((outer, _)) = around.rsplit_once("::") {
                    around = outer;
                    if directives.namespaces.contains(outer) {
                        break;
                    }
                }
                // (`Vorbis::File::tag` never means the `File` of another namespace: only a namespace a source opens is one)
                let real = directives.declares_namespace(around);
                if !real && directives.namespaces.contains(around) && found.is_empty() {
                    continue;
                }
                let (space, tail) = if real && prefix.len() > around.len() { (around, &prefix[around.len() + 2..]) } else { ("", prefix.as_str()) };
                if !found.is_empty() {
                } else if let Some(Some(nominated)) = directives.nominated(files, &path, space, line, tail.split("::").next().unwrap_or(tail)) {
                    let mut all: Vec<NodeId> = nominated.iter().flat_map(|(_, n)| seen(written.get(&format!("{n}::{tail}")))).collect();
                    all.sort_unstable();
                    all.dedup();
                    found = all;
                }
            }
        }
        let [class] = found[..] else { continue };
        let lookup = if visible.is_some() { "translation_unit" } else { "repository" };
        edges.push((definition, class, EdgeType::References, lookup));
        let members: Vec<NodeId> = contained
            .get(&class)
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| {
                graph.get_node(*id).is_ok_and(|m| {
                    m.node_type == NodeType::Function && m.properties.get_string("name") == Some(leaf.as_str())
                })
            })
            .collect();
        // among overloads, the one member with the definition's parameter signature
        let chosen: Vec<NodeId> = if members.len() > 1 {
            match &signature {
                Some(signature) => {
                    let of = |id: &NodeId| graph.get_node(*id).ok().and_then(|m| m.properties.get_string("cpp_parameter_signature")).map(str::to_owned);
                    let exact: Vec<NodeId> = members.iter().copied().filter(|id| of(id).as_ref() == Some(signature)).collect();
                    // `C::f(const fs::path&)` defines `f(const std::filesystem::path&)`: the one member of
                    // those types without their qualifiers, that no other definition has as written, for the one definition of them
                    let all = defined.get(&(prefix.clone(), leaf.clone())).map(Vec::as_slice).unwrap_or_default();
                    let bare = unqualified(signature);
                    if exact.is_empty() && all.iter().filter(|(s, file)| *file == path && unqualified(s) == bare).count() == 1 {
                        let left: Vec<NodeId> = members.into_iter().filter(|id| of(id).is_some_and(|s| unqualified(&s) == bare)).collect();
                        let taken = left.iter().any(|id| of(id).is_some_and(|s| all.iter().any(|(other, _)| *other == s)));
                        if left.len() == 1 && !taken { left } else { Vec::new() }
                    } else {
                        exact
                    }
                }
                None => Vec::new(),
            }
        } else {
            members
        };
        if let [member] = chosen[..] {
            let declaration = graph.get_node(member).is_ok_and(|m| {
                !m.properties.contains_key("body_prefix")
                    // a member defaulted or deleted in the body is already defined
                    && !m.properties.contains_key("cpp_special_definition")
                    && m.properties.get_bool("is_synthetic") != Some(true)
            });
            if declaration {
                edges.push((definition, member, EdgeType::Implements, lookup));
            }
        }
    }
    for (from, to, edge_type, lookup) in edges {
        let _ = graph.add_edge(
            from,
            to,
            edge_type,
            codegraph::PropertyMap::new()
                .with("resolver", OUT_OF_LINE)
                .with("resolved_by", OUT_OF_LINE)
                .with("resolver_evidence_version", 1i64)
                .with("owner_lookup", lookup),
        );
    }
}

/// the parameter signature of a bodyless namespace-scope C++ declaration (a template
/// prototype: no body, neither `= default` nor `= delete`, no class, not synthetic); None for anything else.
fn redeclaration_signature(node: &codegraph::Node) -> Option<String> {
    let p = &node.properties;
    (node.node_type == NodeType::Function
        && p.get_string("language") == Some("cpp")
        && !p.contains_key("body_prefix")
        && !p.contains_key("cpp_special_definition")
        && !p.contains_key("parent_class")
        && p.get_bool("is_synthetic") != Some(true))
    .then(|| p.get_string("cpp_parameter_signature").map(str::to_owned))
    .flatten()
}

/// `other` redeclares `target` (same parameter signature, `other` bodyless): it is not
/// another overload of the target. two templates compare their template signatures,
/// a template and a function that is not one never redeclare each other.
fn redeclares(graph: &CodeGraph, other: NodeId, target: &codegraph::Node) -> bool {
    let Ok(node) = graph.get_node(other) else { return false };
    let Some(signature) = redeclaration_signature(node) else { return false };
    let template = |n: &codegraph::Node| n.properties.get_string("cpp_template_signature").map(str::to_owned);
    match (template(node), template(target)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => target.properties.get_string("cpp_parameter_signature") == Some(signature.as_str()),
        _ => false,
    }
}

fn resolve_calls(graph: &mut CodeGraph) {
    // idempotent, every run starts from the crate's edges
    restore(graph);
    // C++ definitions by qualified name without template arguments
    let mut by_plain_name: HashMap<String, Vec<(NodeId, String, bool)>> = HashMap::new();
    let mut template_edges = Vec::new();
    for (edge_id, edge) in graph.iter_edges() {
        if edge.edge_type == EdgeType::Calls
            && edge.properties.get_string("resolver") == Some("cpp_local_v1")
            && edge.properties.get_bool("template_target") == Some(true)
        {
            template_edges.push(edge_id);
        }
    }
    if !template_edges.is_empty() {
        for (id, node) in graph.iter_nodes() {
            let p = &node.properties;
            // a C definition of a header in the same translation unit counts too
            let language = p.get_string("language");
            if node.node_type == NodeType::Function
                && matches!(language, Some("cpp" | "c"))
                && p.get_bool("is_signature") != Some(true)
            {
                by_plain_name
                    .entry(plain_name(p.get_string("name").unwrap_or("")))
                    .or_default()
                    .push((id, p.get_string("path").unwrap_or("").to_owned(), language == Some("c")));
            }
        }
    }
    let mut demoted: Vec<(codegraph::EdgeId, NodeId, Value)> = Vec::new();
    let mut units = (!template_edges.is_empty()).then(|| TranslationUnits::new(graph));
    for edge_id in template_edges {
        let Ok(edge) = graph.get_edge(edge_id) else { continue };
        let Ok(target) = graph.get_node(edge.target_id) else { continue };
        let name = plain_name(target.properties.get_string("name").unwrap_or(""));
        let Some(others) = by_plain_name.get(&name) else { continue };
        let caller_file = graph.get_node(edge.source_id).ok().and_then(|n| n.properties.get_string("path")).unwrap_or("");
        // only the definitions of the files visible to the site count
        let visible = units.as_mut().and_then(|u| u.visible(caller_file));
        // what a macro writes in a file that includes the caller's adds a function for the types of that file
        let own = units.as_mut().map(|u| u.closure(caller_file)).unwrap_or_default();
        let of_client = |id: NodeId, path: &str| path != caller_file && !own.contains(path)
            && graph.get_node(id).is_ok_and(|n| n.properties.get_bool(macro_functions::OF_MACRO) == Some(true));
        // (the repository rule, for a header no source reaches, counts the C++ definitions only)
        if others.iter().any(|(id, path, c)| {
            *id != edge.target_id
                // a prototype redeclaring the target is not another overload
                && !redeclares(graph, *id, target)
                && !of_client(*id, path)
                && match &visible {
                    Some(files) => files.contains(path),
                    None => !c,
                }
        }) {
            demoted.push((edge_id, edge.source_id, demoted_site(&edge.properties, "overloaded_template")));
        }
    }
    // the edge of a method whose class bodies were proven after blanking macro
    // forms holds when every blanked name is, in the files visible to the site, a macro of the required kind only
    let mut macro_edges = Vec::new();
    for (edge_id, edge) in graph.iter_edges() {
        let p = &edge.properties;
        if edge.edge_type == EdgeType::Calls
            && p.get_string("resolver") == Some("cpp_local_v1")
            && MACRO_KINDS.iter().any(|(edge_key, _)| p.get_string_list_compat(edge_key).is_some_and(|l| !l.is_empty()))
        {
            macro_edges.push(edge_id);
        }
    }
    if !macro_edges.is_empty() {
        // the macros each C++ file defines: one name list per kind of `MACRO_KINDS`, then the other definitions
        let mut defined: HashMap<String, Vec<HashSet<String>>> = HashMap::new();
        for (_, node) in graph.iter_nodes() {
            let p = &node.properties;
            // whatever parser read the file (a `.h` read as C publishes them too)
            let Some(path) = unit_file(node) else { continue };
            let lists = MACRO_KINDS
                .iter()
                .map(|(_, file_key)| *file_key)
                .chain(["cpp_other_macros"])
                .map(|key| p.get_string_list_compat(key).unwrap_or_default().into_iter().collect())
                .collect();
            defined.insert(path.to_owned(), lists);
        }
        let units = units.get_or_insert_with(|| TranslationUnits::new(graph));
        for edge_id in macro_edges {
            if demoted.iter().any(|(id, _, _)| *id == edge_id) {
                continue;
            }
            let Ok(edge) = graph.get_edge(edge_id) else { continue };
            let caller_file = graph.get_node(edge.source_id).ok().and_then(|n| n.properties.get_string("path")).unwrap_or("");
            // the files visible to the site; a header no source reaches: the repository
            let visible = units.visible(caller_file);
            let files: Vec<&Vec<HashSet<String>>> = defined
                .iter()
                .filter(|(path, _)| visible.as_ref().is_none_or(|v| v.contains(*path)))
                .map(|(_, lists)| lists)
                .collect();
            let proven = MACRO_KINDS.iter().enumerate().all(|(kind, (edge_key, _))| {
                edge.properties.get_string_list_compat(edge_key).unwrap_or_default().iter().all(|name| {
                    files.iter().any(|lists| lists[kind].contains(name))
                        && !files.iter().any(|lists| lists.iter().enumerate().any(|(k, l)| k != kind && l.contains(name)))
                })
            });
            if !proven {
                demoted.push((edge_id, edge.source_id, demoted_site(&edge.properties, "class_scope_unproven")));
            }
        }
    }
    // a call that converts an argument, when a visible header declares another function of that name
    let converting: Vec<codegraph::EdgeId> = graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.contains_key(CONVERTING)).map(|(id, _)| id).collect();
    if !converting.is_empty() {
        let mut declared: HashMap<String, Vec<(NodeId, String)>> = HashMap::new();
        for (id, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Function && n.properties.get_string("parent_class").is_none()) {
            let p = &n.properties;
            if let (Some(name), Some(path)) = (p.get_string("qualified_name").or_else(|| p.get_string("name")), p.get_string("path").filter(|p| is_header(p))) {
                declared.entry(plain_name(name)).or_default().push((id, path.to_owned()));
            }
        }
        let units = units.get_or_insert_with(|| TranslationUnits::new(graph));
        for edge_id in converting {
            if demoted.iter().any(|(id, _, _)| *id == edge_id) {
                continue;
            }
            let Ok(edge) = graph.get_edge(edge_id) else { continue };
            let (Ok(caller), Ok(target)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
            let name = plain_name(target.properties.get_string("qualified_name").or_else(|| target.properties.get_string("name")).unwrap_or(""));
            let leaf = name.rsplit("::").next().unwrap_or(&name).to_owned();
            let shape = |n: &codegraph::Node| receiver_expr::written_parameters(n.properties.get_string("signature")?, &leaf, &|t: &str| comparable(t)).map(|(params, ..)| params);
            let own = shape(target);
            let visible = units.closure(caller.properties.get_string("path").unwrap_or(""));
            let other = declared.get(&name).into_iter().flatten().any(|(id, path)| *id != edge.target_id && visible.contains(path)
                && graph.get_node(*id).is_ok_and(|n| shape(n).is_some_and(|params| Some(&params) != own.as_ref() && own.as_ref().is_some_and(|o| o.len() == params.len()))));
            if other {
                let mut site = demoted_site(&edge.properties, "missing_definition");
                let given: Value = serde_json::from_str(edge.properties.get_string(CONVERTING).unwrap_or("{}")).unwrap_or_default();
                for (key, value) in given.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
                    site[key] = value.clone();
                }
                demoted.push((edge_id, edge.source_id, site));
            }
        }
    }
    // the usings of the included headers
    let by_using = header_usings(graph, &mut units, &demoted);
    demoted.extend(by_using);
    // header definitions by qualified name, with their signature and file
    let mut in_headers: HashMap<String, Vec<(NodeId, String, String)>> = HashMap::new();
    for (id, node) in graph.iter_nodes() {
        let p = &node.properties;
        if node.node_type == NodeType::Function
            && p.get_string("language") == Some("cpp")
            && p.get_string("path").is_some_and(is_header)
            // a prototype declares, it is never an overload candidate nor a call target
            && p.get_bool("is_signature") != Some(true)
        {
            let name = p.get_string("name").unwrap_or("").to_owned();
            let path = p.get_string("path").unwrap_or("").to_owned();
            in_headers.entry(name).or_default().push((id, p.get_string("signature").unwrap_or("").to_owned(), path));
        }
    }
    // a header reached through an `#include` written inside namespace `n` declares its
    // names in `n` too (netgen: `namespace netgen {\n#include "geom2d.hpp"\n}`): its definitions also count under
    // `n::name` as overload candidates
    let mut wrapped: Vec<(String, String)> = Vec::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        let (Some(namespace), Ok(module)) = (edge.properties.get_string("namespace"), graph.get_node(edge.target_id)) else {
            continue;
        };
        if let Some(name) = module.properties.get_string("name") {
            wrapped.push((name.to_owned(), namespace.to_owned()));
        }
    }
    if !wrapped.is_empty() {
        let units = units.get_or_insert_with(|| TranslationUnits::new(graph));
        let mut namespaces_of: HashMap<String, HashSet<String>> = HashMap::new();
        for (name, namespace) in &wrapped {
            for candidate in units.candidates(name) {
                for file in units.closure(&candidate) {
                    namespaces_of.entry(file).or_default().insert(namespace.clone());
                }
            }
        }
        let mut extra: Vec<(String, (NodeId, String, String))> = Vec::new();
        for defs in in_headers.values() {
            for (id, signature, path) in defs {
                let Ok(node) = graph.get_node(*id) else { continue };
                // a member of a class is no namespace function (a hidden friend has no `parent_class`)
                if node.properties.get_string("parent_class").is_some() {
                    continue;
                }
                let name = node.properties.get_string("name").unwrap_or("");
                for namespace in namespaces_of.get(path).into_iter().flatten() {
                    if !within(name, namespace) {
                        extra.push((format!("{namespace}::{name}"), (*id, signature.clone(), path.clone())));
                    }
                }
            }
        }
        for (name, def) in extra {
            let entry = in_headers.entry(name).or_default();
            if !entry.iter().any(|(id, _, _)| *id == def.0) {
                entry.push(def);
            }
        }
    }
    if in_headers.is_empty() {
        apply(graph, demoted);
        return;
    }
    // the files' `#include` names, and the repository files by path
    let mut includes: HashMap<String, Vec<String>> = HashMap::new();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        let (Ok(file), Ok(module)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
        if file.node_type == NodeType::CodeFile && file.properties.get_string("language") == Some("cpp") {
            if let (Some(path), Some(name)) = (file.properties.get_string("path"), module.properties.get_string("name")) {
                includes.entry(path.to_owned()).or_default().push(name.to_owned());
            }
        }
    }
    // repository files by base name: an include reaches the files ending with its path
    let mut by_base: HashMap<String, Vec<String>> = HashMap::new();
    for file in includes.keys().cloned().chain(in_headers.values().flatten().map(|(_, _, p)| p.clone())) {
        let base = file.rsplit('/').next().unwrap_or(&file).to_owned();
        let entry = by_base.entry(base).or_default();
        if !entry.contains(&file) {
            entry.push(file);
        }
    }
    let mut reach_cache: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    let mut reached = |from: &str| -> std::collections::HashSet<String> {
        if let Some(found) = reach_cache.get(from) {
            return found.clone();
        }
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![from.to_owned()];
        while let Some(file) = stack.pop() {
            for name in includes.get(&file).into_iter().flatten() {
                let suffix = format!("/{}", name.trim_start_matches("./"));
                let base = name.rsplit('/').next().unwrap_or(name);
                for candidate in by_base.get(base).into_iter().flatten().filter(|f| f.ends_with(&suffix) || *f == name) {
                    if seen.insert(candidate.clone()) {
                        stack.push(candidate.clone());
                    }
                }
            }
        }
        reach_cache.insert(from.to_owned(), seen.clone());
        seen
    };
    for (edge_id, edge) in graph.iter_edges() {
        if edge.edge_type != EdgeType::Calls || edge.properties.get_string("resolver") != Some("cpp_local_v1") {
            continue;
        }
        if demoted.iter().any(|(id, _, _)| *id == edge_id) {
            continue;
        }
        let Ok(target) = graph.get_node(edge.target_id) else { continue };
        let name = target.properties.get_string("name").unwrap_or("");
        let signature = target.properties.get_string("signature").unwrap_or("");
        let Some(defs) = in_headers.get(name) else { continue };
        if !defs.iter().any(|(id, sig, _)| *id != edge.target_id && sig != signature) {
            continue;
        }
        let Some(caller_file) = graph.get_node(edge.source_id).ok().and_then(|n| n.properties.get_string("path")) else { continue };
        let visible = reached(caller_file);
        // a prototype redeclaring the target is not another overload
        let overloaded = defs.iter().any(|(id, sig, path)| {
            *id != edge.target_id && sig != signature && visible.contains(path) && !redeclares(graph, *id, target)
        });
        if !overloaded {
            continue;
        }
        demoted.push((edge_id, edge.source_id, demoted_site(&edge.properties, "overload_set_unproven")));
    }
    apply(graph, demoted);
}

fn apply(graph: &mut CodeGraph, mut demoted: Vec<(codegraph::EdgeId, NodeId, Value)>) {
    // `iter_edges` follows the edge map's random order; the sites of one caller are appended by position
    demoted.sort_by_cached_key(|(_, caller, site)| site_order_key(graph, *caller, site));
    for (edge_id, caller, site) in demoted {
        // the crate edge and the caller's sites before the run, restored
        // by the next run
        let Ok(edge) = graph.get_edge(edge_id) else { continue };
        let kept = json!({"target": edge.target_id, "properties": serde_json::to_value(&edge.properties).unwrap_or(Value::Null)});
        let _ = graph.delete_edge(edge_id);
        let Ok(node) = graph.get_node(caller) else { continue };
        let current = node.properties.get_string("unresolved_call_sites").unwrap_or("[]").to_owned();
        let mut kept_edges: Vec<Value> =
            serde_json::from_str(node.properties.get_string(DEMOTED).unwrap_or("[]")).unwrap_or_default();
        kept_edges.push(kept);
        let original = node.properties.get_string(ORIGINAL).map(str::to_owned).unwrap_or_else(|| current.clone());
        let mut sites: Vec<Value> = serde_json::from_str(&current).unwrap_or_default();
        sites.push(site);
        let names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        let props = node
            .properties
            .clone()
            .with("unresolved_count", sites.len() as i64)
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&sites).unwrap())
            .with(ORIGINAL, original)
            .with(DEMOTED, serde_json::to_string(&kept_edges).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
}

/// the source position of a demoted site (caller file, line, column, end line, end column), then its stable
/// identity (call site id, callee).
fn site_order_key(graph: &CodeGraph, caller: NodeId, site: &Value) -> (String, [i64; 4], String, String) {
    let path = graph.get_node(caller).ok().and_then(|n| n.properties.get_string("path")).unwrap_or("").to_owned();
    let int = |k: &str| site[k].as_i64().unwrap_or(i64::MAX);
    let text = |k: &str| site[k].as_str().unwrap_or("").to_owned();
    (path, [int("line"), int("column"), int("endLine"), int("endColumn")], text("callSiteId"), text("callee"))
}

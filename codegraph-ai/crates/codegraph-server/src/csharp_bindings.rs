// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! C# types across files without the
//! compiler. A type name is looked up as C# does (enclosing types and their members, then each enclosing
//! namespace from the innermost: the types it declares, then the `using` directives of that level; global
//! usings of the project, `.cs` and `.csproj`/`Directory.Build.*` ones, at the compilation unit level). It binds
//! only to a name unique in that scope: two candidates, an alias, a member or an inherited member of a type the
//! repository does not declare leave it unresolved with its reason. The base list gets `Extends`/`Implements`
//! edges; `Type.M(…)` calls get an edge to the only static, simple method `M` of that arity declared by the type.
//! Instance calls and overloads that cannot be proven stay unresolved.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Deserialize, Clone, Default, Debug)]
struct Using {
    target: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default, rename = "static")]
    static_: bool,
    #[serde(default)]
    global: bool,
    /// Under a condition nobody can decide here (a property an imported file sets): only a name nothing else gives.
    #[serde(default)]
    unsure: bool,
}

/// One enclosing namespace level (innermost first, the compilation unit `""` last) and its directives.
#[derive(Deserialize, Clone, Default, Debug)]
struct Level {
    ns: String,
    #[serde(default)]
    usings: Vec<Using>,
}

#[derive(Deserialize, Debug)]
struct StaticSite {
    receiver: String,
    name: String,
    arity: usize,
    scope: usize,
    #[serde(rename = "typeStart")]
    type_start: Option<i64>,
    /// type arguments written at the call (absent: 0)
    #[serde(rename = "typeArgs", default)]
    type_args: usize,
}

struct TypeNode {
    id: NodeId,
    path: String,
    project: Option<PathBuf>,
    full: String,
    arity: usize,
    partial: bool,
    /// A nested type its subclasses do not see.
    private: bool,
    kind: String,
    members: Vec<String>,
    scope: Option<usize>,
    outer_start: Option<i64>,
    bases: Vec<String>,
    unresolved: Vec<String>,
    methods: Vec<NodeId>,
}

struct Method {
    name: String,
    arity: usize,
    /// the arity shape is known (a simple method, or one with
    /// `csharp_required_arity`; a graph of an older extractor has neither on a non-simple method)
    known: bool,
    required: usize,
    params_array: bool,
    static_: bool,
    virtual_: bool,
    conditional: bool,
    generic: bool,
    /// the written type of the `this` parameter of an extension method
    extension: Option<String>,
}

impl Method {
    /// `n` arguments fit the parameters (every required one given, no more
    /// than declared unless a `params` array takes them; the array itself counts as one argument).
    fn accepts(&self, n: usize) -> bool {
        self.required <= n && (n <= self.arity || self.params_array)
    }
    /// Exactly `n` parameters, none optional, no `params` array.
    fn exact(&self, n: usize) -> bool {
        !self.params_array && self.required == self.arity && self.arity == n
    }
}

/// the candidates accepting `n` arguments; among several, the only exact one
/// when every other is a `params` method (C# prefers the normal form to the expanded one).
fn select<'a>(family: &[(NodeId, &'a Method)], n: usize) -> Vec<(NodeId, &'a Method)> {
    let mut targets: Vec<(NodeId, &Method)> = family.iter().copied().filter(|(_, m)| m.accepts(n)).collect();
    // a `params` method with as many parameters as arguments may take them in its normal form: the
    // count alone does not decide (the types do, in the common pass)
    if targets.len() > 1 && targets.iter().any(|(_, m)| m.params_array && m.arity == n) {
        return targets;
    }
    if targets.len() > 1 && targets.iter().filter(|(_, m)| m.exact(n)).count() == 1 && targets.iter().all(|(_, m)| m.exact(n) || m.params_array) {
        targets.retain(|(_, m)| m.exact(n));
    }
    targets
}

/// A type of the repository: every partial part of `full` with that generic arity in one project.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Group {
    project: Option<PathBuf>,
    full: String,
    arity: usize,
}

type Lookup = Result<Group, &'static str>;

const MAX_DEPTH: usize = 16;
/// `Microsoft.NET.Sdk` implicit usings (`<ImplicitUsings>enable</ImplicitUsings>`).
const IMPLICIT: &[&str] = &[
    "System",
    "System.Collections.Generic",
    "System.IO",
    "System.Linq",
    "System.Net.Http",
    "System.Threading",
    "System.Threading.Tasks",
];

pub(crate) struct Index {
    nodes: Vec<TypeNode>,
    groups: HashMap<(String, usize), HashMap<Option<PathBuf>, Vec<usize>>>,
    by_start: HashMap<(String, i64), usize>,
    files: HashMap<String, (Option<PathBuf>, Vec<Vec<Level>>)>,
    global_usings: HashMap<Option<PathBuf>, Vec<Using>>,
    namespaces: HashSet<String>,
    methods: HashMap<NodeId, Method>,
    /// extension methods by name: (method, declaring type node)
    extensions: HashMap<String, Vec<(NodeId, usize)>>,
    /// an external base of an enclosing type is presumed not to declare the name
    /// looked up (receiver pass only)
    lenient: bool,
    /// only types are looked up (a type position): a field or a property of the name hides none
    types_only: bool,
    /// the position in `nodes` of each type node
    index_of: HashMap<NodeId, usize>,
}

fn join(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_owned()
    } else {
        format!("{ns}.{name}")
    }
}

fn identifier(s: &str) -> bool {
    let s = s.strip_prefix('@').unwrap_or(s);
    s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `global::A.B.C<T, U>(args)` -> (["A", "B", "C"], 2, true); None for forms that are not a plain type name.
fn parse_type(text: &str) -> Option<(Vec<String>, usize, bool)> {
    let mut text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let global = text.starts_with("global::");
    if global {
        text = text["global::".len()..].to_owned();
    }
    if text.contains("::") {
        return None;
    }
    let mut segments = Vec::new();
    let mut arity = 0;
    let mut current = String::new();
    let mut depth = 0usize;
    let mut generic = false;
    for c in text.chars() {
        match c {
            '(' if depth == 0 => break,
            '<' => {
                depth += 1;
                if depth == 1 {
                    generic = true;
                    arity = 1;
                    continue;
                }
            }
            '>' => {
                depth = depth.checked_sub(1)?;
                continue;
            }
            ',' if depth == 1 => {
                arity += 1;
                continue;
            }
            '.' if depth == 0 => {
                if generic || !identifier(&current) {
                    return None; // a generic qualifier is not followed
                }
                segments.push(std::mem::take(&mut current));
                arity = 0;
                continue;
            }
            _ => {}
        }
        if depth == 0 {
            if generic {
                return None; // `A<T>x`, `A<T>?`, `A<T>[]`
            }
            current.push(c);
        }
    }
    if depth != 0 || !identifier(&current) {
        return None;
    }
    segments.push(current);
    Some((segments, arity, global))
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    Some(tag[at..].split('"').next()?.to_owned())
}

/// The value of `<Name>value</Name>` elements of the unconditional `<PropertyGroup>`s of an MSBuild file.
fn msbuild_properties(text: &str, properties: &mut HashMap<String, String>) {
    for (at, _) in text.match_indices("<PropertyGroup") {
        let Some(open) = text[at..].find('>') else { continue };
        if attribute(&text[at..at + open], "Condition").is_some() {
            continue;
        }
        let body_start = at + open + 1;
        let Some(len) = text[body_start..].find("</PropertyGroup>") else { continue };
        let body = &text[body_start..body_start + len];
        for (lt, _) in body.match_indices('<') {
            let rest = &body[lt + 1..];
            let Some(close) = rest.find('>') else { continue };
            let name = &rest[..close];
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue; // closing tag, comment or element with attributes (possibly conditional)
            }
            let value = &rest[close + 1..];
            if let Some(end) = value.find(&format!("</{name}>")) {
                if !value[..end].contains('<') {
                    properties.insert(name.to_owned(), value[..end].trim().to_owned());
                }
            }
        }
    }
}

/// Not a property name: says that the project imports files that are not read.
const IMPORTS: &str = "<imports>";

/// `'$(Name)' == 'value'` / `!=` with the known properties (an unknown one is empty, as in MSBuild); None for
/// any other condition.
fn evaluate(condition: &str, properties: &HashMap<String, String>) -> Option<bool> {
    let (left, right, equal) = match condition.split_once("==") {
        Some((l, r)) => (l, r, true),
        None => {
            let (l, r) = condition.split_once("!=")?;
            (l, r, false)
        }
    };
    let operand = |s: &str| -> Option<String> {
        let s = s.trim().strip_prefix('\'')?.strip_suffix('\'')?;
        match s.strip_prefix("$(").and_then(|p| p.strip_suffix(')')) {
            Some(name) if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => match properties.get(name) {
                Some(v) => Some(v.clone()),
                // a file the project imports may set it
                None if properties.contains_key(IMPORTS) => None,
                None => Some(String::new()),
            },
            Some(_) => None,
            None if !s.contains('$') && !s.contains('@') && !s.contains('%') => Some(s.to_owned()),
            None => None,
        }
    };
    let (l, r) = (operand(left)?, operand(right)?);
    Some(l.eq_ignore_ascii_case(&r) == equal)
}

/// The `<Using …/>` items and `ImplicitUsings` of an MSBuild file. An item under a condition counts only when the
/// condition evaluates to true; an unevaluable condition drops a namespace import (fewer bindings) but keeps an
/// alias (it may hide a name) and a removal.
/// Those imports go to `unsure`: they give a name nothing else gives.
fn msbuild_items(text: &str, properties: &HashMap<String, String>, out: &mut Vec<Using>, removed: &mut HashSet<String>, unsure: &mut Vec<Using>) {
    for (at, _) in text.match_indices("<Using ") {
        let Some(end) = text[at..].find('>') else { continue };
        let tag = &text[at..at + end];
        let group = text[..at].rfind("<ItemGroup").filter(|g| !text[*g..at].contains("</ItemGroup>"));
        let group_condition = group.and_then(|g| text[g..].find('>').and_then(|e| attribute(&text[g..g + e], "Condition")));
        let conditions: Vec<String> = group_condition.into_iter().chain(attribute(tag, "Condition")).collect();
        let holds: Option<bool> = conditions.iter().try_fold(true, |all, c| evaluate(c, properties).map(|v| all && v));
        if let Some(target) = attribute(tag, "Include") {
            let alias = attribute(tag, "Alias").map(|a| a.trim().to_owned());
            if holds == Some(true) || holds.is_none() {
                let open = holds.is_none() && alias.is_none();
                let list = if open { &mut *unsure } else { &mut *out };
                list.push(Using {
                    unsure: open,
                    target: target.trim().trim_start_matches("global::").to_owned(),
                    alias,
                    static_: attribute(tag, "Static").is_some_and(|s| s.trim().eq_ignore_ascii_case("true")),
                    global: true,
                });
            }
        } else if let Some(target) = attribute(tag, "Remove") {
            if holds != Some(false) {
                removed.insert(target.trim().to_owned());
            }
        }
    }
    if properties.get("ImplicitUsings").is_some_and(|v| v.eq_ignore_ascii_case("enable") || v.eq_ignore_ascii_case("true")) {
        for t in IMPLICIT {
            if !out.iter().any(|u| u.target == *t && u.alias.is_none()) {
                out.push(Using { target: (*t).to_owned(), alias: None, static_: false, global: true, unsure: false });
            }
        }
    }
}

/// The directory of the nearest `*.csproj` above a source file (the C# project compiling it, SDK globbing).
fn project_of(path: &str, cache: &mut HashMap<PathBuf, Option<PathBuf>>) -> Option<PathBuf> {
    let mut dir = Path::new(path).parent();
    let mut visited = Vec::new();
    let found = loop {
        let Some(d) = dir else { break None };
        if let Some(known) = cache.get(d) {
            break known.clone();
        }
        visited.push(d.to_path_buf());
        let has = std::fs::read_dir(d)
            .map(|entries| entries.flatten().any(|e| e.path().extension().is_some_and(|x| x == "csproj")))
            .unwrap_or(false);
        if has {
            break Some(d.to_path_buf());
        }
        dir = d.parent();
    };
    for d in visited {
        cache.insert(d, found.clone());
    }
    found
}

/// The nearest `name` at or above `dir`.
fn nearest(dir: &Path, name: &str) -> Option<String> {
    let mut current = Some(dir);
    while let Some(d) = current {
        if let Ok(text) = std::fs::read_to_string(d.join(name)) {
            return Some(text);
        }
        current = d.parent();
    }
    None
}

/// Global usings of a project: `Directory.Build.props`, the project file(s), `Directory.Build.targets` (MSBuild
/// order: the nearest of each Directory file), conditions evaluated with the properties they define.
fn project_usings(project: &Path) -> Vec<Using> {
    let mut csproj: Vec<_> = std::fs::read_dir(project)
        .map(|entries| entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "csproj")).collect())
        .unwrap_or_default();
    csproj.sort();
    let mut files: Vec<String> = Vec::new();
    files.extend(nearest(project, "Directory.Build.props"));
    files.extend(csproj.iter().filter_map(|p| std::fs::read_to_string(p).ok()));
    files.extend(nearest(project, "Directory.Build.targets"));
    let mut properties = HashMap::new();
    if files.iter().any(|t| t.contains("<Import ")) {
        properties.insert(IMPORTS.to_owned(), String::new());
    }
    for text in &files {
        msbuild_properties(text, &mut properties);
    }
    let mut out = Vec::new();
    let (mut removed, mut unsure) = (HashSet::new(), Vec::new());
    for text in &files {
        msbuild_items(text, &properties, &mut out, &mut removed, &mut unsure);
    }
    out.extend(unsure);
    out.retain(|u| !removed.contains(&u.target));
    out
}

impl Index {
    fn build(graph: &CodeGraph) -> Option<Self> {
        let mut index = Index {
            nodes: Vec::new(),
            groups: HashMap::new(),
            by_start: HashMap::new(),
            files: HashMap::new(),
            global_usings: HashMap::new(),
            namespaces: HashSet::new(),
            methods: HashMap::new(),
            extensions: HashMap::new(),
            lenient: false,
            types_only: false,
            index_of: HashMap::new(),
        };
        let mut projects = HashMap::new();
        let mut node_of: HashMap<NodeId, usize> = HashMap::new();
        for (id, node) in graph.iter_nodes() {
            let p = &node.properties;
            if p.get_string("language") != Some("csharp") {
                continue;
            }
            let Some(path) = p.get_string("path") else { continue };
            match node.node_type {
                NodeType::CodeFile => {
                    let Some(scopes) = p.get_string("csharp_scopes").and_then(|s| serde_json::from_str::<Vec<Vec<Level>>>(s).ok()) else {
                        continue;
                    };
                    let project = project_of(path, &mut projects);
                    let globals: Vec<Using> = scopes.iter().flatten().filter(|l| l.ns.is_empty()).flat_map(|l| l.usings.iter().filter(|u| u.global).cloned()).collect();
                    let list = index.global_usings.entry(project.clone()).or_default();
                    for u in globals {
                        if !list.iter().any(|x| x.target == u.target && x.alias == u.alias && x.static_ == u.static_) {
                            list.push(u);
                        }
                    }
                    index.files.insert(path.to_owned(), (project, scopes));
                }
                // a delegate is a type without members
                NodeType::Class | NodeType::Interface | NodeType::Type => {
                    let delegate = node.node_type == NodeType::Type;
                    let Some(arity) = p.get_int("csharp_type_arity") else { continue };
                    let namespace = p.get_string("csharp_namespace").unwrap_or("").to_owned();
                    let mut ns = namespace.as_str();
                    while !ns.is_empty() {
                        index.namespaces.insert(ns.to_owned());
                        ns = ns.rsplit_once('.').map(|(a, _)| a).unwrap_or("");
                    }
                    let i = index.nodes.len();
                    node_of.insert(id, i);
                    let start = p.get_int("declaration_start_byte").unwrap_or(-1);
                    index.by_start.insert((path.to_owned(), start), i);
                    index.nodes.push(TypeNode {
                        id,
                        path: path.to_owned(),
                        project: project_of(path, &mut projects),
                        full: p.get_string(if delegate { "qualified_name" } else { "name" }).unwrap_or("").to_owned(),
                        arity: arity as usize,
                        partial: p.get_bool("csharp_partial").unwrap_or(false),
                        kind: if delegate { "delegate" } else { p.get_string("csharp_type_kind").unwrap_or("class") }.to_owned(),
                        private: p.get_bool("csharp_private") == Some(true),
                        members: p.get_string_list_compat("csharp_members").unwrap_or_default(),
                        scope: p.get_int("csharp_scope").map(|s| s as usize),
                        outer_start: p.get_int("csharp_outer_start"),
                        bases: p.get_string_list_compat("source_base_types").unwrap_or_default(),
                        unresolved: p.get_string_list_compat("unresolved_base_types").unwrap_or_default(),
                        methods: Vec::new(),
                    });
                }
                NodeType::Function if p.get_string("execution_scope_kind") == Some("method") && p.get_int("csharp_arity").is_some() => {
                    index.methods.insert(
                        id,
                        Method {
                            name: p.get_string("name").unwrap_or("").to_owned(),
                            arity: p.get_int("csharp_arity").unwrap_or(0) as usize,
                            known: p.get_bool("csharp_simple").unwrap_or(false)
                                || p.get_int("csharp_required_arity").is_some(),
                            required: p
                                .get_int("csharp_required_arity")
                                .or_else(|| p.get_int("csharp_arity"))
                                .unwrap_or(0) as usize,
                            params_array: p.get_bool("csharp_params_array").unwrap_or(false),
                            static_: p.get_bool("is_static").unwrap_or(false),
                            virtual_: p.get_bool("csharp_virtual").unwrap_or(true),
                            // a target under `#if` (`csharp_guarded`) is never bound
                            // across files: another configuration may bind the call elsewhere
                            conditional: p.get_bool("csharp_conditional").unwrap_or(true)
                                || p.get_bool("csharp_guarded").unwrap_or(false),
                            generic: p.get_bool("csharp_generic").unwrap_or(false),
                            extension: p.get_string("csharp_extension_type").map(str::to_owned),
                        },
                    );
                }
                _ => {}
            }
        }
        if index.files.is_empty() {
            return None;
        }
        for (_, edge) in graph.iter_edges() {
            if edge.edge_type == EdgeType::Contains && index.methods.contains_key(&edge.target_id) {
                if let Some(&i) = node_of.get(&edge.source_id) {
                    index.nodes[i].methods.push(edge.target_id);
                }
            }
        }
        for (i, t) in index.nodes.iter().enumerate() {
            index.groups.entry((t.full.clone(), t.arity)).or_default().entry(t.project.clone()).or_default().push(i);
            for id in &t.methods {
                if let Some(m) = index.methods.get(id).filter(|m| m.static_ && m.extension.is_some()) {
                    index.extensions.entry(m.name.clone()).or_default().push((*id, i));
                }
            }
        }
        let mut cache = HashMap::new();
        for project in index.global_usings.keys().cloned().collect::<Vec<_>>() {
            if let Some(dir) = &project {
                let extra = cache.entry(dir.clone()).or_insert_with(|| project_usings(dir)).clone();
                index.global_usings.get_mut(&project).unwrap().extend(extra);
            }
        }
        index.index_of = node_of;
        Some(index)
    }

    fn group_nodes(&self, g: &Group) -> &[usize] {
        self.groups.get(&(g.full.clone(), g.arity)).and_then(|p| p.get(&g.project)).map(Vec::as_slice).unwrap_or(&[])
    }

    fn group_of(&self, i: usize) -> Group {
        let t = &self.nodes[i];
        Group { project: t.project.clone(), full: t.full.clone(), arity: t.arity }
    }

    /// The repository type `full`/`arity` seen from `project`: the one of the project itself (a source type wins
    /// over a referenced one), else the only one of the repository. Several non-partial declarations are ambiguous.
    fn type_group(&self, full: &str, arity: usize, project: &Option<PathBuf>) -> Result<Option<Group>, &'static str> {
        let Some(by_project) = self.groups.get(&(full.to_owned(), arity)) else { return Ok(None) };
        let (owner, nodes) = match by_project.get(project) {
            Some(nodes) => (project.clone(), nodes),
            None if by_project.len() == 1 => {
                let (p, n) = by_project.iter().next().unwrap();
                (p.clone(), n)
            }
            None => return Err("ambiguous"),
        };
        if nodes.len() > 1 && !nodes.iter().all(|&i| self.nodes[i].partial) {
            return Err("ambiguous");
        }
        Ok(Some(Group { project: owner, full: full.to_owned(), arity }))
    }

    fn members(&self, g: &Group) -> HashSet<&str> {
        self.group_nodes(g).iter().flat_map(|&i| self.nodes[i].members.iter().map(String::as_str)).collect()
    }

    /// The type enclosing node `i` (its outer type), if any.
    fn outer(&self, i: usize) -> Option<usize> {
        let t = &self.nodes[i];
        t.outer_start.and_then(|s| self.by_start.get(&(t.path.clone(), s)).copied())
    }

    /// Whether a member named `name` may be inherited by `g`: an error when a base is not a repository type
    /// (its members are unknown) or declares it.
    fn inherited(&self, g: &Group, name: &str, depth: usize) -> Result<(), &'static str> {
        if depth > MAX_DEPTH {
            return Err("depth");
        }
        for &i in self.group_nodes(g) {
            let t = &self.nodes[i];
            let bases: &[String] = match t.kind.as_str() {
                "enum" | "struct" | "record_struct" => &[],
                // only the first entry of a class base list can be a class: interfaces are not in its scope
                "interface" => &t.bases,
                _ => &t.bases[..t.bases.len().min(1)],
            };
            for base in bases {
                let b = match self.resolve_base(i, base, depth + 1) {
                    Ok(b) => b,
                    Err("external") if self.lenient => continue,
                    Err(_) => return Err("inherited_member_unproven"),
                };
                let base_kind = self.group_nodes(&b).first().map(|&j| self.nodes[j].kind.as_str()).unwrap_or("");
                if t.kind != "interface" && base_kind == "interface" {
                    continue;
                }
                if self.members(&b).contains(name) {
                    return Err("inherited_member");
                }
                self.inherited(&b, name, depth + 1)?;
            }
        }
        Ok(())
    }

    /// the nested type `name` a type inherits from its bases, nearest first; an external base is
    /// presumed not to have it.
    fn inherited_type(&self, g: &Group, name: &str, arity: usize, depth: usize) -> Result<Option<Group>, &'static str> {
        if depth > MAX_DEPTH {
            return Err("depth");
        }
        for &i in self.group_nodes(g) {
            let t = &self.nodes[i];
            let bases: &[String] = match t.kind.as_str() {
                "enum" | "struct" | "record_struct" | "delegate" => &[],
                "interface" => &t.bases,
                _ => &t.bases[..t.bases.len().min(1)],
            };
            for base in bases {
                let b = match self.resolve_base(i, base, depth + 1) {
                    Ok(b) => b,
                    Err("external") if self.lenient => continue,
                    Err(_) => return Err("inherited_member_unproven"),
                };
                if t.kind != "interface" && self.kind_of(&b) == "interface" {
                    continue;
                }
                if let Some(nested) = self.type_group(&join(&b.full, name), arity, &b.project)? {
                    if !self.group_nodes(&nested).iter().all(|&j| self.nodes[j].private) {
                        return Ok(Some(nested));
                    }
                }
                if let Some(nested) = self.inherited_type(&b, name, arity, depth + 1)? {
                    return Ok(Some(nested));
                }
            }
        }
        Ok(None)
    }

    /// Simple name lookup of a type at a position: enclosing types `outer` (innermost first), then the namespace
    /// levels of `levels` with their using directives.
    fn simple(&self, project: &Option<PathBuf>, levels: &[Level], mut outer: Option<usize>, name: &str, arity: usize, depth: usize) -> Lookup {
        if depth > MAX_DEPTH {
            return Err("depth");
        }
        while let Some(i) = outer {
            let g = self.group_of(i);
            if self.members(&g).contains(name) {
                match self.type_group(&join(&g.full, name), arity, &g.project)? {
                    Some(nested) => return Ok(nested),
                    None if self.types_only => {}
                    None => return Err("member_shadow"),
                }
            }
            // in a type position the nested types of the bases are in scope
            if self.types_only {
                if let Some(nested) = self.inherited_type(&g, name, arity, depth)? {
                    return Ok(nested);
                }
            } else {
                self.inherited(&g, name, depth)?;
            }
            outer = self.outer(i);
        }
        for level in levels {
            if let Some(g) = self.type_group(&join(&level.ns, name), arity, project)? {
                return Ok(g);
            }
            let globals = if level.ns.is_empty() { self.global_usings.get(project).map(Vec::as_slice).unwrap_or(&[]) } else { &[] };
            let mut found: HashSet<Group> = HashSet::new();
            for u in level.usings.iter().filter(|u| !u.global).chain(globals).filter(|u| !u.unsure) {
                if let Some(alias) = &u.alias {
                    if alias == name {
                        // `using U = A.B;` names the repository type `A.B` (a fully qualified target);
                        // anything else (a namespace, a generic, an external type) stays open
                        if arity != 0 {
                            return Err("using_alias");
                        }
                        let Some((segments, a, _)) = parse_type(&u.target) else { return Err("using_alias") };
                        return self.type_group(&segments.join("."), a, project)?.ok_or("using_alias");
                    }
                    continue;
                }
                if u.static_ {
                    let Some((segments, a, _)) = parse_type(&u.target) else { continue };
                    if let Some(s) = self.type_group(&segments.join("."), a, project)? {
                        if self.members(&s).contains(name) {
                            match self.type_group(&join(&s.full, name), arity, &s.project)? {
                                Some(nested) => {
                                    found.insert(nested);
                                }
                                None => return Err("using_static_member"),
                            }
                        }
                    }
                    continue;
                }
                if let Some(g) = self.type_group(&join(&u.target, name), arity, project)? {
                    found.insert(g);
                }
            }
            match found.len() {
                0 => {}
                1 => return Ok(found.into_iter().next().unwrap()),
                _ => return Err("ambiguous"),
            }
        }
        let mut found: HashSet<Group> = HashSet::new();
        for u in self.global_usings.get(project).into_iter().flatten().filter(|u| u.unsure) {
            found.extend(self.type_group(&join(&u.target, name), arity, project)?);
        }
        match found.len() {
            0 => Err("external"),
            1 => Ok(found.into_iter().next().unwrap()),
            _ => Err("ambiguous"),
        }
    }

    /// A (possibly qualified) type name at a position.
    fn lookup(&self, project: &Option<PathBuf>, levels: &[Level], outer: Option<usize>, text: &str, depth: usize) -> Lookup {
        let Some((segments, arity, global)) = parse_type(text) else { return Err("type_syntax_unproven") };
        if global {
            return self.type_group(&segments.join("."), arity, project)?.ok_or("external");
        }
        if segments.len() == 1 {
            return self.simple(project, levels, outer, &segments[0], arity, depth);
        }
        let first = &segments[0];
        let rest = segments[1..].join(".");
        let aliased: Vec<&Using> = levels.iter().flat_map(|l| l.usings.iter()).chain(self.global_usings.get(project).into_iter().flatten()).filter(|u| u.alias.as_deref() == Some(first)).collect();
        if !aliased.is_empty() {
            // `U.X` with `using U = A.B;`: the repository type `A.B.X` (a nested type of the type
            // `A.B`, or a type of the namespace `A.B`); several aliases of that name or another target stay open
            let [u] = aliased.as_slice() else { return Err("using_alias") };
            let Some((segments, 0, _)) = parse_type(&u.target) else { return Err("using_alias") };
            return self.type_group(&format!("{}.{rest}", segments.join(".")), arity, project)?.ok_or("using_alias");
        }
        let as_type = match self.simple(project, levels, outer, first, 0, depth) {
            Ok(g) => Some(g),
            Err("external") => None,
            Err(e) => return Err(e),
        };
        let as_namespace = levels.iter().find(|l| self.namespaces.contains(&join(&l.ns, first))).map(|l| join(&l.ns, &segments.join(".")));
        match (as_type, as_namespace) {
            (Some(_), Some(_)) => Err("ambiguous"),
            (Some(g), None) => self.type_group(&join(&g.full, &rest), arity, &g.project)?.ok_or("external"),
            (None, Some(full)) => self.type_group(&full, arity, project)?.ok_or("external"),
            (None, None) => Err("external"),
        }
    }

    fn levels(&self, i: usize) -> Option<&[Level]> {
        let t = &self.nodes[i];
        let (_, scopes) = self.files.get(&t.path)?;
        scopes.get(t.scope?).map(Vec::as_slice)
    }

    /// A base type name of node `i`, looked up from its declaration (outer types, not its own members).
    fn resolve_base(&self, i: usize, text: &str, depth: usize) -> Lookup {
        let levels = self.levels(i).ok_or("scope_unknown")?;
        self.lookup(&self.nodes[i].project, levels, self.outer(i), text, depth)
    }

    /// `Type.M(…)`: the only static, simple, unconditional method `M` of that arity declared by the type.
    fn static_call(&self, path: &str, site: &StaticSite) -> Result<NodeId, &'static str> {
        let (project, scopes) = self.files.get(path).ok_or("scope_unknown")?;
        let levels = scopes.get(site.scope).ok_or("scope_unknown")?;
        let outer = match site.type_start {
            Some(start) => Some(*self.by_start.get(&(path.to_owned(), start)).ok_or("scope_unknown")?),
            None => None,
        };
        let g = self.lookup(project, levels, outer, &site.receiver, 0)?;
        let nodes = self.group_nodes(&g);
        let family: Vec<(NodeId, &Method)> = nodes
            .iter()
            .flat_map(|&i| self.nodes[i].methods.iter())
            .filter_map(|id| self.methods.get(id).filter(|m| m.name == site.name).map(|m| (*id, m)))
            .collect();
        if family.is_empty() {
            let based = nodes.iter().any(|&i| !self.nodes[i].bases.is_empty() && self.nodes[i].kind != "enum");
            return Err(if based { "inherited_or_external" } else { "undefined_method" });
        }
        if family.iter().any(|(_, m)| !m.known) {
            return Err("optional_or_generic_overload_unproven");
        }
        let targets = select(&family, site.arity);
        let [(id, m)] = targets.as_slice() else { return Err("method_overload_unproven") };
        if m.virtual_ || m.conditional {
            return Err("dispatch_unproven");
        }
        if !m.static_ {
            return Err("static_binding_unproven");
        }
        // written type arguments name a generic method
        if site.type_args > 0 && !m.generic {
            return Err("method_overload_unproven");
        }
        Ok(*id)
    }
}

impl Index {
    /// `M(…)` from a type declaring no `M`: the static method `M` of the one type a
    /// `using static` directive of the nearest namespace level imports it from (members declared directly in that type,
    /// C# §14.5.3). No enclosing type may declare or inherit a member `M`; a `using static` of a type outside the
    /// repository, several types, an overload set or a non-static, virtual, conditional or extension method stay open.
    fn using_static_call(&self, path: &str, site: &StaticSite) -> Result<NodeId, &'static str> {
        let (project, scopes) = self.files.get(path).ok_or("scope_unknown")?;
        let levels = scopes.get(site.scope).ok_or("scope_unknown")?;
        let start = site.type_start.ok_or("type_context_unproven")?;
        let mut outer = Some(*self.by_start.get(&(path.to_owned(), start)).ok_or("scope_unknown")?);
        while let Some(i) = outer {
            let t = &self.nodes[i];
            if t.members.iter().any(|m| *m == site.name)
                || t.methods.iter().any(|id| self.methods.get(id).is_some_and(|m| m.name == site.name))
                || (!t.bases.is_empty() && t.kind != "enum")
                || t.partial
            {
                return Err("enclosing_member_unproven");
            }
            outer = self.outer(i);
        }
        for level in levels {
            let globals = if level.ns.is_empty() { self.global_usings.get(project).map(Vec::as_slice).unwrap_or(&[]) } else { &[] };
            let mut found: Vec<Group> = Vec::new();
            for u in level.usings.iter().filter(|u| !u.global).chain(globals).filter(|u| u.static_ && u.alias.is_none()) {
                let Some((segments, a, _)) = parse_type(&u.target) else { return Err("using_static_unproven") };
                let Some(g) = self.type_group(&segments.join("."), a, project)? else { return Err("using_static_external") };
                let declares = self.group_nodes(&g).iter().any(|&i| {
                    self.nodes[i].methods.iter().any(|id| self.methods.get(id).is_some_and(|m| m.name == site.name))
                });
                if declares {
                    if !found.contains(&g) {
                        found.push(g);
                    }
                } else if self.members(&g).contains(site.name.as_str()) {
                    return Err("using_static_member");
                }
            }
            let g = match found.as_slice() {
                [] => continue,
                [g] => g.clone(),
                _ => return Err("ambiguous"),
            };
            let family: Vec<(NodeId, &Method)> = self
                .group_nodes(&g)
                .iter()
                .flat_map(|&i| self.nodes[i].methods.iter())
                .filter_map(|id| self.methods.get(id).filter(|m| m.name == site.name).map(|m| (*id, m)))
                .collect();
            if family.iter().any(|(_, m)| !m.known) {
                return Err("optional_or_generic_overload_unproven");
            }
            let targets = select(&family, site.arity);
            let [(id, m)] = targets.as_slice() else { return Err("method_overload_unproven") };
            if m.virtual_ || m.conditional || !m.static_ || m.extension.is_some() || (site.type_args > 0 && !m.generic) {
                return Err("static_binding_unproven");
            }
            return Ok(*id);
        }
        Err("external")
    }
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    revert_receiver_types(graph);
    let Some(mut index) = Index::build(graph) else { return };
    // base lists
    let mut base_edges = Vec::new();
    for (i, t) in index.nodes.iter().enumerate() {
        if t.unresolved.is_empty() || t.partial {
            continue; // a partial part: as the in-file resolver
        }
        let mut left = Vec::new();
        for base in &t.unresolved {
            let target = index.resolve_base(i, base, 0).ok().and_then(|g| match index.group_nodes(&g) {
                [j] if *j != i && !index.nodes[*j].partial => Some(*j),
                _ => None,
            });
            match target {
                Some(j) => base_edges.push((i, j)),
                None => left.push(base.clone()),
            }
        }
        if left.len() != t.unresolved.len() {
            if let Ok(node) = graph.get_node(t.id) {
                let props = node.properties.clone().with("unresolved_base_types", left);
                let _ = graph.update_node_properties(t.id, props);
            }
        }
    }
    for (i, j) in base_edges {
        let edge = if index.nodes[j].kind == "interface" { EdgeType::Implements } else { EdgeType::Extends };
        let props = PropertyMap::new().with("resolver", "csharp_scope_type_v1").with("resolved_by", "csharp_scope_type_v1");
        let _ = graph.add_edge(index.nodes[i].id, index.nodes[j].id, edge, props);
    }
    attributes(graph, &index);
    // `Type.M(…)` sites
    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("csharp") && n.properties.get_string("unresolved_call_sites").is_some_and(|s| s.contains("csharpStatic") || s.contains("csharpUsingStatic")))
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut remaining = Vec::new();
        let mut changed = false;
        for site in sites {
            // else an unqualified call through the `using static` directives
            let using_static = || {
                let mut s = site["csharpUsingStatic"].clone();
                s["receiver"] = Value::from("");
                serde_json::from_value::<StaticSite>(s).ok().and_then(|s| index.using_static_call(&path, &s).ok())
            };
            let Some(target) = serde_json::from_value::<StaticSite>(site["csharpStatic"].clone()).ok().and_then(|s| index.static_call(&path, &s).ok()).or_else(using_static) else {
                remaining.push(site);
                continue;
            };
            changed = true;
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", "csharp_static_call_v1")
                .with("resolved_by", "csharp_static_call_v1")
                .with("is_direct", true)
                .with("binding", site["callee"].as_str().unwrap_or("").to_owned())
                .with("call_site_callee", site["callee"].as_str().unwrap_or("").to_owned())
                .with("call_site_kind", "invocation_expression")
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [
                ("line", "call_site_line"),
                ("column", "call_site_column"),
                ("endLine", "call_site_end_line"),
                ("endColumn", "call_site_end_column"),
                ("startByte", "call_site_start_byte"),
            ] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            // a call, caller or target under `#if`
            if site["guarded"].as_bool() == Some(true)
                || graph.get_node(target).is_ok_and(|n| n.properties.get_bool("csharp_guarded") == Some(true))
            {
                props = props.with("conditional", true);
            }
            let _ = graph.add_edge(caller, target, EdgeType::Calls, props);
        }
        if !changed {
            continue;
        }
        let names: Vec<String> = remaining.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
        let props = node
            .properties
            .clone()
            .with("unresolved_count", remaining.len() as i64)
            .with("unresolved_calls", names)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        let _ = graph.update_node_properties(caller, props);
    }
    index.lenient = true;
    receiver_types(graph, &index);
}

/// `C.M(…)` (also in lambdas and with
/// an external base around the site), `f.M(…)` through the declared type of `f`, `M(…)`/`this.M(…)`/`base.M(…)`
/// through the enclosing type, to the only method `M` of that arity of the type or of its repository bases.
const RECEIVER_RESOLVER: &str = "csharp_receiver_type_v1";
/// The sites the receiver pass resolved, kept on the caller: they come back on every pass, also when the file of
/// the target was parsed again (its edges went with its nodes).
const RECEIVER_SITES: &str = "csharp_receiver_resolved_sites";
/// `object` members: never a repository edge.
const OBJECT_MEMBERS: &[&str] = &["ToString", "Equals", "GetHashCode", "GetType", "MemberwiseClone", "ReferenceEquals", "Finalize"];

fn site_list(graph: &CodeGraph, id: NodeId) -> Vec<Value> {
    graph
        .get_node(id)
        .ok()
        .and_then(|n| n.properties.get_string("unresolved_call_sites"))
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default()
}

fn store_sites(graph: &mut CodeGraph, id: NodeId, sites: &[Value]) {
    let Ok(node) = graph.get_node(id) else { return };
    let names: Vec<String> = sites.iter().filter_map(|s| s["callee"].as_str().map(str::to_owned)).collect();
    let props = node
        .properties
        .clone()
        .with("unresolved_count", sites.len() as i64)
        .with("unresolved_calls", names)
        .with("unresolved_call_sites", serde_json::to_string(sites).unwrap_or_else(|_| "[]".to_owned()));
    let _ = graph.update_node_properties(id, props);
}

fn revert_receiver_types(graph: &mut CodeGraph) {
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::Calls && e.properties.get_string("resolver") == Some(RECEIVER_RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let callers: Vec<(NodeId, String)> = graph
        .iter_nodes()
        .filter_map(|(id, n)| n.properties.get_string(RECEIVER_SITES).map(|raw| (id, raw.to_owned())))
        .collect();
    for (id, raw) in callers {
        let mut current = site_list(graph, id);
        for site in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
            if !current.iter().any(|s| s["callSiteId"] == site["callSiteId"]) {
                current.push(site);
            }
        }
        store_sites(graph, id, &current);
        if let Ok(node) = graph.get_node(id) {
            let mut props = node.properties.clone();
            props.remove(RECEIVER_SITES);
            let _ = graph.update_node_properties(id, props);
        }
    }
}

/// what a type name written in a C# file names, for the static evaluator of the common pass.
pub(crate) enum TypeName {
    /// The nodes of the type (every part of a partial one).
    Class(Vec<NodeId>),
    External,
    Unknown,
}

impl Index {
    /// The index for the static evaluator: an external base is presumed not to declare the names looked up.
    pub(crate) fn for_flow(graph: &CodeGraph) -> Option<Self> {
        let mut index = Self::build(graph)?;
        index.lenient = true;
        index.types_only = true;
        Some(index)
    }

    /// The type `text` (`A.B<,>`: the generic arity by its commas) written in `path`, inside the type node `within`.
    pub(crate) fn type_name(&self, path: &str, within: Option<NodeId>, text: &str) -> TypeName {
        let Some((project, scopes)) = self.files.get(path) else { return TypeName::Unknown };
        let outer = within.and_then(|id| self.index_of.get(&id).copied());
        let levels: &[Level] = match outer.and_then(|i| self.levels(i)) {
            Some(l) => l,
            None => scopes.first().map(Vec::as_slice).unwrap_or(&[]),
        };
        match self.lookup(project, levels, outer, text, 0) {
            Ok(g) => TypeName::Class(self.group_nodes(&g).iter().map(|&i| self.nodes[i].id).collect()),
            Err("external") => TypeName::External,
            Err(_) => TypeName::Unknown,
        }
    }

    /// The full names a type name written in `path` that no type of the repository has may stand for, through the namespaces
    /// around the place and the usings in force.
    pub(crate) fn outside_names(&self, path: &str, within: Option<NodeId>, written: &str) -> Vec<String> {
        let Some((project, scopes)) = self.files.get(path) else { return Vec::new() };
        let written = written.trim_start_matches("global::");
        let outer = within.and_then(|id| self.index_of.get(&id).copied());
        let levels: &[Level] = outer.and_then(|i| self.levels(i)).unwrap_or(scopes.first().map(Vec::as_slice).unwrap_or(&[]));
        let (first, rest) = written.split_once('.').map_or((written, ""), |(f, _)| (f, &written[f.len()..]));
        let mut out = Vec::new();
        let globals = self.global_usings.get(project).map(Vec::as_slice).unwrap_or(&[]);
        for level in levels {
            let mut ns = level.ns.as_str();
            while !ns.is_empty() {
                out.push(join(ns, written));
                ns = ns.rsplit_once('.').map_or("", |(o, _)| o);
            }
            for u in level.usings.iter().chain(if level.ns.is_empty() { globals } else { &[] }) {
                match &u.alias {
                    Some(alias) if alias == first => out.push(format!("{}{rest}", u.target)),
                    None if !u.static_ => out.push(join(&u.target, written)),
                    _ => {}
                }
            }
        }
        out.push(written.to_owned());
        out
    }

    /// The types whose static members a `using static` in force in `path` imports; None when one is not a repository
    /// type (it may declare any name).
    pub(crate) fn static_imports(&self, path: &str, within: Option<NodeId>) -> Option<Vec<Vec<NodeId>>> {
        let (project, scopes) = self.files.get(path)?;
        let outer = within.and_then(|id| self.index_of.get(&id).copied());
        let levels: &[Level] = outer.and_then(|i| self.levels(i)).unwrap_or(scopes.first().map(Vec::as_slice).unwrap_or(&[]));
        let mut out = Vec::new();
        for u in levels.iter().flat_map(|l| l.usings.iter()).chain(self.global_usings.get(project).into_iter().flatten()).filter(|u| u.static_ && u.alias.is_none()) {
            let (segments, a, _) = parse_type(&u.target)?;
            let g = self.type_group(&segments.join("."), a, project).ok()??;
            let ids: Vec<NodeId> = self.group_nodes(&g).iter().map(|&i| self.nodes[i].id).collect();
            if !out.contains(&ids) {
                out.push(ids);
            }
        }
        Some(out)
    }

    /// Every part of the type of node `id`.
    pub(crate) fn parts(&self, id: NodeId) -> Vec<NodeId> {
        match self.index_of.get(&id).copied() {
            Some(i) => self.group_nodes(&self.group_of(i)).iter().map(|&i| self.nodes[i].id).collect(),
            None => vec![id],
        }
    }
}

impl Index {
    fn kind_of(&self, g: &Group) -> &str {
        self.group_nodes(g).first().map(|&i| self.nodes[i].kind.as_str()).unwrap_or("")
    }

    /// The method `name`/`arity` of the type `g` or of its bases: the type's own methods first (one of that arity
    /// hides the bases'), else the bases, which must all be repository types.
    fn find_method(&self, g: &Group, name: &str, arity: usize, depth: usize) -> Result<NodeId, &'static str> {
        if depth > MAX_DEPTH {
            return Err("depth");
        }
        let family: Vec<(NodeId, &Method)> = self
            .group_nodes(g)
            .iter()
            .flat_map(|&i| self.nodes[i].methods.iter())
            .filter_map(|id| self.methods.get(id).filter(|m| m.name == name).map(|m| (*id, m)))
            .collect();
        if family.is_empty() {
            if self.members(g).contains(name) {
                return Err("member_shadow"); // a field, property, event or nested type hides the bases' methods
            }
        } else {
            if family.iter().any(|(_, m)| !m.known) {
                return Err("optional_or_generic_overload_unproven");
            }
            let targets = select(&family, arity);
            match targets.as_slice() {
                [(id, m)] => return if m.conditional { Err("conditional_target") } else { Ok(*id) },
                [] => {}
                _ => return Err("method_overload_unproven"),
            }
        }
        self.find_in_bases(g, name, arity, depth)
    }

    /// The method `name`/`arity` of the bases of `g` (a class: its base class only; an interface: one distinct
    /// target of all its bases).
    fn find_in_bases(&self, g: &Group, name: &str, arity: usize, depth: usize) -> Result<NodeId, &'static str> {
        if OBJECT_MEMBERS.contains(&name) {
            return Err("object_member");
        }
        let kind = self.kind_of(g).to_owned();
        let mut found: Option<NodeId> = None;
        let mut seen: HashSet<Group> = HashSet::new();
        for &i in self.group_nodes(g) {
            let t = &self.nodes[i];
            let bases: &[String] = match kind.as_str() {
                "enum" | "struct" | "record_struct" => &[],
                "interface" => &t.bases,
                _ => &t.bases[..t.bases.len().min(1)],
            };
            for base in bases {
                let b = self.resolve_base(i, base, depth + 1).map_err(|_| "external_base")?;
                if !seen.insert(b.clone()) {
                    continue;
                }
                if kind != "interface" && self.kind_of(&b) == "interface" {
                    continue; // the base class is `object`
                }
                let target = self.find_method(&b, name, arity, depth + 1)?;
                match found {
                    None => found = Some(target),
                    Some(f) if f == target => {}
                    Some(_) => return Err("ambiguous_base"),
                }
            }
        }
        found.ok_or("undefined_method")
    }

    /// The type node declared at `start` in `path`.
    fn at(&self, path: &str, start: &Value) -> Result<Option<usize>, &'static str> {
        match start.as_i64() {
            Some(s) => Ok(Some(*self.by_start.get(&(path.to_owned(), s)).ok_or("scope_unknown")?)),
            None => Ok(None),
        }
    }

    /// The type named `text` at scope `scope` inside the type at `start`.
    fn type_at(&self, path: &str, scope: &Value, start: &Value, text: &str) -> Lookup {
        let (project, scopes) = self.files.get(path).ok_or("scope_unknown")?;
        let levels = scope.as_u64().and_then(|s| scopes.get(s as usize)).ok_or("scope_unknown")?;
        self.lookup(project, levels, self.at(path, start)?, text, 0)
    }

    /// `C.M(…)` with `C` a type: only a static method compiles (a member or variable named like its type hides the
    /// type and is never looked up as one).
    fn static_target(&self, id: NodeId) -> Result<NodeId, &'static str> {
        if self.methods.get(&id).is_some_and(|m| m.static_) { Ok(id) } else { Err("static_binding_unproven") }
    }

    /// the type `g` and its repository bases (classes and interfaces).
    fn ancestors(&self, g: &Group) -> Vec<Group> {
        let mut out = vec![g.clone()];
        let mut next = 0;
        while next < out.len() && out.len() <= MAX_DEPTH {
            let current = out[next].clone();
            next += 1;
            for &i in self.group_nodes(&current) {
                for base in &self.nodes[i].bases {
                    if let Ok(b) = self.resolve_base(i, base, 0) {
                        if !out.contains(&b) {
                            out.push(b);
                        }
                    }
                }
            }
        }
        out
    }

    /// `x.M(…)` with `x` of the repository type
    /// `g` declaring no method `M` (nor its bases): the one extension method `M(this T, …)` accepting the arguments
    /// whose `T` (looked up from its declaring type) is `g` or one of its bases, declared by a static class visible
    /// from the call (its name looked up from the call's scope reaches it: same or enclosing namespace, `using`).
    fn find_extension(&self, path: &str, ev: &Value, g: &Group, name: &str, arity: usize) -> Result<NodeId, &'static str> {
        let candidates = self.extensions.get(name).ok_or("undefined_method")?;
        let ancestors = self.ancestors(g);
        let mut found: Vec<NodeId> = Vec::new();
        for &(id, i) in candidates {
            let Some(m) = self.methods.get(&id) else { continue };
            if m.conditional || !m.known || !m.accepts(arity + 1) {
                continue;
            }
            let Some(this) = m.extension.as_deref() else { continue };
            if !self.resolve_base(i, this, 0).is_ok_and(|t| ancestors.contains(&t)) {
                continue;
            }
            let declaring = self.group_of(i);
            let simple = declaring.full.rsplit('.').next().unwrap_or(&declaring.full).to_owned();
            if self.type_at(path, &ev["scope"], &ev["typeStart"], &simple).ok() != Some(declaring) {
                continue;
            }
            if !found.contains(&id) {
                found.push(id);
            }
        }
        match found.as_slice() {
            [one] => Ok(*one),
            [] => Err("undefined_method"),
            _ => Err("ambiguous_extension"),
        }
    }

    /// The target of one site from its `csharpReceiver` evidence, else from its `csharpStatic` one.
    fn receiver_target(&self, path: &str, site: &Value) -> Result<NodeId, &'static str> {
        let ev = &site["csharpReceiver"];
        let static_ = &site["csharpStatic"];
        let (Some(name), Some(arity)) = (
            ev["name"].as_str().or_else(|| static_["name"].as_str()),
            ev["arity"].as_u64().or_else(|| static_["arity"].as_u64()).map(|a| a as usize),
        ) else {
            return Err("no_evidence");
        };
        match ev["form"].as_str() {
            Some("variable") => {
                let g = self.type_at(path, &ev["declScope"], &ev["declTypeStart"], ev["type"].as_str().unwrap_or(""))?;
                if ev["nullable"].as_bool() == Some(true) && matches!(self.kind_of(&g), "struct" | "record_struct" | "enum") {
                    return Err("nullable_value_type");
                }
                match self.find_method(&g, name, arity, 0) {
                    // no instance method of the type or of its bases
                    Err("undefined_method") => self.find_extension(path, ev, &g, name, arity),
                    other => other,
                }
            }
            Some("enclosing") => {
                let mut i = self.at(path, &ev["typeStart"])?.ok_or("type_context_unproven")?;
                loop {
                    match self.find_method(&self.group_of(i), name, arity, 0) {
                        Err("undefined_method") if ev["this"].as_bool() != Some(true) => {
                            i = self.outer(i).ok_or("undefined_method")?;
                        }
                        other => return other,
                    }
                }
            }
            Some("base") => {
                let i = self.at(path, &ev["typeStart"])?.ok_or("type_context_unproven")?;
                self.find_in_bases(&self.group_of(i), name, arity, 0)
            }
            Some("type") => {
                let g = self.type_at(path, &ev["scope"], &ev["typeStart"], ev["receiver"].as_str().unwrap_or(""))?;
                self.static_target(self.find_method(&g, name, arity, 0)?)
            }
            _ if static_.is_object() => {
                let g = self.type_at(path, &static_["scope"], &static_["typeStart"], static_["receiver"].as_str().unwrap_or(""))?;
                self.static_target(self.find_method(&g, name, arity, 0)?)
            }
            _ => Err("no_evidence"),
        }
    }
}

fn receiver_types(graph: &mut CodeGraph, index: &Index) {
    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            n.node_type == NodeType::Function
                && n.properties.get_string("language") == Some("csharp")
                && n.properties.get_string("unresolved_call_sites").is_some_and(|s| s.contains("csharpReceiver") || s.contains("csharpStatic"))
        })
        .map(|(id, _)| id)
        .collect();
    for caller in callers {
        let path = graph.get_node(caller).ok().and_then(|n| n.properties.get_string("path").map(str::to_owned)).unwrap_or_default();
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        for site in site_list(graph, caller) {
            // written type arguments name a generic method
            let type_args = site["csharpReceiver"]["typeArgs"].as_u64().or_else(|| site["csharpStatic"]["typeArgs"].as_u64()).unwrap_or(0);
            match index.receiver_target(&path, &site) {
                Ok(target) if type_args == 0 || index.methods.get(&target).is_some_and(|m| m.generic) => resolved.push((target, site)),
                _ => remaining.push(site),
            }
        }
        if resolved.is_empty() {
            continue;
        }
        for (target, site) in &resolved {
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", RECEIVER_RESOLVER)
                .with("resolved_by", RECEIVER_RESOLVER)
                .with("is_direct", true)
                .with("binding", site["callee"].as_str().unwrap_or("").to_owned())
                .with("call_site_callee", site["callee"].as_str().unwrap_or("").to_owned())
                .with("call_site_kind", "invocation_expression")
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [
                ("line", "call_site_line"),
                ("column", "call_site_column"),
                ("endLine", "call_site_end_line"),
                ("endColumn", "call_site_end_column"),
                ("startByte", "call_site_start_byte"),
            ] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            // a call, caller or target under `#if`
            if site["guarded"].as_bool() == Some(true)
                || graph.get_node(*target).is_ok_and(|n| n.properties.get_bool("csharp_guarded") == Some(true))
            {
                props = props.with("conditional", true);
            }
            let _ = graph.add_edge(caller, *target, EdgeType::Calls, props);
        }
        store_sites(graph, caller, &remaining);
        let sites: Vec<&Value> = resolved.iter().map(|(_, site)| site).collect();
        if let Ok(node) = graph.get_node(caller) {
            let props = node.properties.clone().with(RECEIVER_SITES, serde_json::to_string(&sites).unwrap_or_else(|_| "[]".to_owned()));
            let _ = graph.update_node_properties(caller, props);
        }
    }
}

/// C#: every attribute use
/// (`annotation_uses` of a type or method) is looked up as a type from its owner's scope (outside the type for the
/// type's own attributes, inside it for members and parameters), as `Name` and as `NameAttribute`: exactly one
/// repository type gives `References` owner → it (`csharp_attribute_v1`); both forms found is the C# ambiguity
/// (CS1614), no edge. Recomputed on every pass.
fn attributes(graph: &mut CodeGraph, index: &Index) {
    const RESOLVER: &str = "csharp_attribute_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let type_of: HashMap<NodeId, usize> = index.nodes.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    // the type declaring each member node
    let mut member_of: HashMap<NodeId, usize> = HashMap::new();
    for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains) {
        if let Some(&i) = type_of.get(&e.source_id) {
            member_of.entry(e.target_id).or_insert(i);
        }
    }
    let owners: Vec<(NodeId, String)> = graph
        .iter_nodes()
        .filter(|(_, n)| n.properties.get_string("language") == Some("csharp"))
        .filter_map(|(id, n)| Some((id, n.properties.get_string("annotation_uses")?.to_owned())))
        .collect();
    let mut edges: std::collections::BTreeMap<(NodeId, NodeId), (String, std::collections::BTreeSet<String>)> = Default::default();
    for (owner, raw) in owners {
        let (i, outer) = match type_of.get(&owner) {
            Some(&i) => (i, index.outer(i)),
            None => match member_of.get(&owner) {
                Some(&i) => (i, Some(i)),
                None => continue,
            },
        };
        let Some(levels) = index.levels(i) else { continue };
        let project = &index.nodes[i].project;
        for u in serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default() {
            let (Some(text), Some(element)) = (u["annotation"].as_str(), u["element"].as_str()) else { continue };
            let name: String = text[..text.find('(').unwrap_or(text.len())].chars().filter(|c| !c.is_whitespace()).collect();
            if name.is_empty() {
                continue;
            }
            let mut forms = vec![name.clone()];
            if !name.ends_with("Attribute") {
                forms.push(format!("{name}Attribute"));
            }
            let found: Vec<NodeId> = forms
                .iter()
                .filter_map(|form| index.lookup(project, levels, outer, form, 0).ok())
                .filter_map(|g| match index.group_nodes(&g) {
                    [j] => Some(index.nodes[*j].id),
                    _ => None,
                })
                .collect();
            if let [target] = found.as_slice() {
                if *target != owner {
                    edges.entry((owner, *target)).or_insert_with(|| (name.clone(), Default::default())).1.insert(element.to_owned());
                }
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

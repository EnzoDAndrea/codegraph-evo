// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Go package pass. A package is the files of one
//! directory with one package clause (`go_package`).
//!
//! - a named type of the repository (struct or defined type, unique by name in its package)
//!   implements a repository interface (at least one method, methods only, not generic) when its method set
//!   (value and pointer receivers) has every method of the interface with the identical normalised signature
//!   (parameter and result types without names; a package-local type qualified by its package). An interface with
//!   an unexported method is implemented only inside its package. Edge `Implements` type → interface.
//! - a call site `x.g(…)` / `x.f.h.g(…)` the file left unresolved, with the declared type of `x`,
//!   follows the struct fields declared in the package (each type unique by name in the package, each field
//!   declared by name in its struct with a package-local type) to the unique method `g` of the final type;
//!   anything else stays unresolved.
//!
//! The pass is idempotent: its edges carry their resolver, are removed and rebuilt on every run, and the sites it
//! resolves are restored from `go_package_original_sites` first.
//!
//! - the method set of an interface includes the sets of the interfaces it embeds
//!   (each the unique Interface of that name in the package, recursively); anything else embedded leaves the set
//!   incomplete. `Implements` and the receiver chains use the complete set (a method of an interface receiver is
//!   `interface_dispatch`).
//! - `x.m()` on a struct `S` of the package without method or field `m` follows the
//!   embedded fields by depth (Go selector rule): one method at the shallowest depth ⇒ edge (`go_promoted_v1`);
//!   several ⇒ `ambiguous_selector`; an unknown embedded type at that depth ⇒ `unknown_embedded`; a field ⇒
//!   `promoted_field`; an interface method ⇒ `interface_dispatch`.
//!
//! - `go.mod` nodes (`go_module`, `go_mod_replaces`) map an import path of the module to the directory of a
//!   repository package; an embedded `q.T` (struct or interface) is that package's exported type when the file
//!   imports it as `q`; a signature's `"path".T` of such a package is written as its package-local type.
//! - interfaces embedded from other packages complete the interface's set (an unexported method from another
//!   package leaves it incomplete);
//! - a struct's method set for `Implements` has its promoted methods (selector rule, same visit);
//! - a field missing from a struct of a receiver chain is looked up among the promoted fields by the same rule.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

const CALL_RESOLVER: &str = "go_package_v1";
const PROMOTED_RESOLVER: &str = "go_promoted_v1";
const IMPLEMENTS_RESOLVER: &str = "go_method_set_v1";
/// the deepest embedding level followed.
const MAX_DEPTH: usize = 8;

/// The outcome of a receiver chain site.
enum Outcome {
    Edge(NodeId, &'static str, Option<i64>),
    Reason(&'static str),
    Open,
}

/// what the selector rule finds for a name through the embedded fields.
enum Selection {
    /// a method of a struct or defined type, at a depth
    Method(NodeId, usize),
    /// a method of an embedded interface with a complete set (its canonical signature)
    InterfaceMethod(String),
    /// a field (its type: package and package-local name, None when not followed)
    Field(Option<(usize, String)>),
    Ambiguous,
    Unknown,
    Missing,
}

/// A type of the repository: (package index, package-local name).
type TypeKey = (usize, String);

/// (name, canonical signature) of every method of `interface`, with the embedded
/// interfaces (of the package, or of another package of the repository), or None when the set
/// is not complete.
fn interface_set(
    graph: &CodeGraph,
    children: &HashMap<NodeId, Vec<NodeId>>,
    embedded_type: &dyn Fn(NodeId, usize, &str) -> Option<(usize, NodeId)>,
    canon: &dyn Fn(&str, usize) -> String,
    interface: NodeId,
    package: usize,
    visiting: &mut Vec<NodeId>,
) -> Option<BTreeMap<String, String>> {
    if visiting.contains(&interface) {
        return None;
    }
    let node = graph.get_node(interface).ok()?;
    if node.node_type != NodeType::Interface || node.properties.get_bool("go_interface_generic") != Some(false) {
        return None;
    }
    let others = node.properties.get_int("go_interface_non_method_elements")?;
    let embedded: Vec<String> = match node.properties.get_string("go_interface_embedded") {
        Some(raw) => serde_json::from_str(raw).ok()?,
        None if others == 0 => Vec::new(),
        None => return None,
    };
    if embedded.len() as i64 != others {
        return None;
    }
    let mut set: BTreeMap<String, String> = BTreeMap::new();
    let add = |set: &mut BTreeMap<String, String>, name: String, signature: String| -> Option<()> {
        match set.get(&name) {
            Some(existing) if *existing != signature => None,
            _ => {
                set.insert(name, signature);
                Some(())
            }
        }
    };
    for child in children.get(&interface).into_iter().flatten() {
        let Ok(m) = graph.get_node(*child) else { continue };
        if m.node_type != NodeType::Function {
            continue;
        }
        let name = m.properties.get_string("name")?.to_owned();
        let signature = canon(m.properties.get_string("go_method_signature")?, package);
        add(&mut set, name, signature)?;
    }
    visiting.push(interface);
    for name in embedded {
        if name.is_empty() {
            return None;
        }
        let (inner_package, inner_id) = embedded_type(interface, package, &name)?;
        let inner = interface_set(graph, children, embedded_type, canon, inner_id, inner_package, visiting)?;
        // an unexported method of another package cannot be implemented here
        if inner_package != package && inner.keys().any(|n| !exported(n)) {
            return None;
        }
        for (name, signature) in inner {
            add(&mut set, name, signature)?;
        }
    }
    visiting.pop();
    Some(set)
}

type Package = (String, String);

/// the files built only for some systems or tags. A package declares a name once per build: definitions in
/// several files, each with its constraint, are the alternatives of one function.
#[derive(Default)]
pub(crate) struct Builds(HashMap<String, String>);

impl Builds {
    pub(crate) fn new(graph: &CodeGraph) -> Self {
        Self(graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile)
            .filter_map(|(_, n)| Some((n.properties.get_string("path")?.to_owned(), n.properties.get_string("go_build")?.to_owned()))).collect())
    }

    /// Which of the files `declared`, all with a definition of one name in one package, a call in the file `from` may reach: the
    /// only one, the one built with the caller, or all of them when each is of a build of its own. (A file built by no build,
    /// `ignore`, is a program of its own.)
    pub(crate) fn reachable(&self, declared: &[&str], from: &str) -> Vec<usize> {
        let of = |path: &str| self.0.get(path).map(String::as_str);
        let ignored = |path: &str| path != from && of(path).is_some_and(|b| b == "ignore" || b.starts_with("ignore ;"));
        let all: Vec<usize> = (0..declared.len()).filter(|i| !ignored(declared[*i])).collect();
        if all.len() < 2 {
            return all;
        }
        let mut files: Vec<&str> = all.iter().map(|i| declared[*i]).collect();
        files.sort_unstable();
        files.dedup();
        if files.len() != all.len() || files.iter().any(|f| of(f).is_none()) {
            return Vec::new();
        }
        let with_caller: Vec<usize> = all.iter().copied().filter(|i| of(from).is_some() && of(declared[*i]) == of(from)).collect();
        if with_caller.len() == 1 {
            return with_caller;
        }
        let mut constraints: Vec<&str> = files.iter().filter_map(|f| of(f)).collect();
        constraints.sort_unstable();
        constraints.dedup();
        if constraints.len() == all.len() { all } else { Vec::new() }
    }

    fn choose(&self, graph: &CodeGraph, ids: &[NodeId], from: &str) -> Vec<NodeId> {
        let paths: Vec<String> = ids.iter().map(|id| graph.get_node(*id).ok().and_then(|n| n.properties.get_string("path")).unwrap_or("").to_owned()).collect();
        self.reachable(&paths.iter().map(String::as_str).collect::<Vec<_>>(), from).into_iter().map(|i| ids[i]).collect()
    }
}

fn directory(path: &str) -> String {
    path.rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default()
}

fn exported(name: &str) -> bool {
    name.starts_with(|c: char| c.is_uppercase())
}

/// The field name of an embedded type entry (`T`, `q.T`).
fn field_name(entry: &str) -> &str {
    entry.rsplit('.').next().unwrap_or(entry)
}

/// A `go.mod` module: its directory, module path and replaced paths.
type Module = (String, String, Vec<String>);

/// the repository package of an import path, among the packages (not `_test`) of each directory.
fn module_package(modules: &[Module], directory_packages: &HashMap<String, Vec<usize>>, import: &str) -> Option<usize> {
    let mut best: Vec<&Module> = Vec::new();
    for module in modules {
        let (_, path, _) = module;
        if import == path || import.starts_with(&format!("{path}/")) {
            match best.first().map(|b| b.1.len().cmp(&path.len())) {
                Some(std::cmp::Ordering::Greater) => {}
                Some(std::cmp::Ordering::Equal) => best.push(module),
                _ => best = vec![module],
            }
        }
    }
    let [(dir, module, replaces)] = best.as_slice() else { return None };
    if replaces.iter().any(|r| import == r || import.starts_with(&format!("{r}/"))) {
        return None;
    }
    let rest = import[module.len()..].trim_start_matches('/');
    let target = if rest.is_empty() { dir.clone() } else if dir.is_empty() { rest.to_owned() } else { format!("{dir}/{rest}") };
    match directory_packages.get(&target).map(Vec::as_slice) {
        Some([only]) => Some(*only),
        _ => None,
    }
}

/// what each Go file imports, by the name it uses: the directory of the repository package, or
/// None for a package of another module. A dot import is named `.`. A repository without `go.mod` gives the files and their dot
/// imports only: every file is here (a name without a package is one of the file's own package).
pub(crate) fn package_imports(graph: &CodeGraph) -> HashMap<String, HashMap<String, Option<String>>> {
    let go = |n: &codegraph::Node| n.properties.get_string("language") == Some("go");
    let mut modules: Vec<Module> = Vec::new();
    let mut packages: Vec<Package> = Vec::new();
    let mut directory_packages: HashMap<String, Vec<usize>> = HashMap::new();
    for (_, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile && go(n)) {
        let Some(path) = n.properties.get_string("path") else { continue };
        if let Some(module) = n.properties.get_string("go_module") {
            let replaces = n.properties.get_string("go_mod_replaces").and_then(|r| serde_json::from_str(r).ok()).unwrap_or_default();
            modules.push((directory(path), module.to_owned(), replaces));
        } else if let Some(package) = n.properties.get_string("go_package").filter(|p| !p.ends_with("_test")) {
            let key = (directory(path), package.to_owned());
            if !packages.contains(&key) {
                directory_packages.entry(key.0.clone()).or_default().push(packages.len());
                packages.push(key);
            }
        }
    }
    let mut out: HashMap<String, HashMap<String, Option<String>>> = graph.iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile && go(n) && n.properties.get_string("go_package").is_some())
        .filter_map(|(_, n)| Some((n.properties.get_string("path")?.to_owned(), HashMap::new()))).collect();
    for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
        let (Ok(file), Ok(module)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
        if file.node_type != NodeType::CodeFile || !go(file) {
            continue;
        }
        let (Some(path), Some(import)) = (file.properties.get_string("path"), module.properties.get_string("name")) else { continue };
        if modules.is_empty() && edge.properties.get_string("alias") != Some(".") {
            continue;
        }
        let package = module_package(&modules, &directory_packages, import).map(|i| &packages[i]);
        let name = match (edge.properties.get_string("alias"), package) {
            (Some(alias), _) => alias.to_owned(),
            (None, Some((_, name))) => name.clone(),
            // the name of an external package is, by convention, the last segment that is no version
            (None, None) => {
                let mut segments = import.rsplit('/').filter(|s| !(s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit()) && s.len() > 1));
                segments.next().unwrap_or(import).to_owned()
            }
        };
        out.entry(path.to_owned()).or_default().insert(name, package.map(|(dir, _)| dir.clone()));
    }
    out
}

pub(super) fn resolve(graph: &mut CodeGraph) {
    let go = |n: &codegraph::Node| n.properties.get_string("language") == Some("go");
    if !graph.iter_nodes().any(|(_, n)| go(n) && n.node_type == NodeType::CodeFile) {
        return;
    }
    // Idempotence: previous edges of the pass go, resolved sites come back.
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| {
            matches!(e.properties.get_string("resolver"), Some(CALL_RESOLVER | PROMOTED_RESOLVER | IMPLEMENTS_RESOLVER))
        })
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let originals: Vec<_> = graph
        .iter_nodes()
        .filter_map(|(id, n)| {
            let raw = n.properties.get_string("go_package_original_sites")?;
            let sites: Vec<Value> = serde_json::from_str(raw).ok()?;
            let names = site_names(&sites);
            Some((id, n.properties.clone().with("unresolved_call_sites", raw).with("unresolved_calls", names)
                .with("unresolved_count", sites.len() as i64)))
        })
        .collect();
    for (id, props) in originals {
        let _ = graph.update_node_properties(id, props);
    }

    // Packages by file path.
    let mut packages: Vec<Package> = Vec::new();
    let mut package_index: HashMap<Package, usize> = HashMap::new();
    let mut file_package: HashMap<String, usize> = HashMap::new();
    // the `go.mod` modules (directory, module path, replaced paths)
    let mut modules: Vec<(String, String, Vec<String>)> = Vec::new();
    for (_, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::CodeFile && go(n)) {
        if let (Some(path), Some(module)) = (n.properties.get_string("path"), n.properties.get_string("go_module")) {
            let replaces: Vec<String> =
                n.properties.get_string("go_mod_replaces").and_then(|r| serde_json::from_str(r).ok()).unwrap_or_default();
            modules.push((directory(path), module.to_owned(), replaces));
            continue;
        }
        let (Some(path), Some(package)) = (n.properties.get_string("path"), n.properties.get_string("go_package")) else {
            continue;
        };
        let key = (directory(path), package.to_owned());
        let index = *package_index.entry(key.clone()).or_insert_with(|| {
            packages.push(key);
            packages.len() - 1
        });
        file_package.insert(path.to_owned(), index);
    }
    let package_of = |n: &codegraph::Node| n.properties.get_string("path").and_then(|p| file_package.get(p)).copied();
    let is_go_file = |n: &codegraph::Node| n.properties.get_string("path").is_some_and(|p| p.ends_with(".go"));

    // the package (not `_test`) of each directory, the imports of each file
    let mut directory_packages: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, (dir, name)) in packages.iter().enumerate() {
        if !name.ends_with("_test") {
            directory_packages.entry(dir.clone()).or_default().push(index);
        }
    }
    let mut file_imports: HashMap<String, Vec<(Option<String>, String)>> = HashMap::new();
    if !modules.is_empty() {
        for (_, edge) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Imports) {
            let (Ok(file), Ok(module)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
            if file.node_type != NodeType::CodeFile || !go(file) {
                continue;
            }
            if let (Some(path), Some(import)) = (file.properties.get_string("path"), module.properties.get_string("name")) {
                let alias = edge.properties.get_string("alias").map(str::to_owned);
                file_imports.entry(path.to_owned()).or_default().push((alias, import.to_owned()));
            }
        }
    }
    // the repository package of an import path
    let import_package = |import: &str| -> Option<usize> { module_package(&modules, &directory_packages, import) };
    // the type an embedded entry written in `path` (package `package`) denotes
    let entry_type = |path: &str, package: usize, entry: &str| -> Option<TypeKey> {
        if entry.is_empty() {
            return None;
        }
        let Some((qualifier, name)) = entry.split_once('.') else { return Some((package, entry.to_owned())) };
        if !exported(name) {
            return None;
        }
        let mut found: Vec<usize> = file_imports
            .get(path)
            .into_iter()
            .flatten()
            .filter_map(|(alias, import)| {
                let target = import_package(import)?;
                let matches = match alias {
                    Some(alias) => alias == qualifier,
                    None => packages[target].1 == qualifier,
                };
                matches.then_some(target)
            })
            .collect();
        found.sort();
        found.dedup();
        match found.as_slice() {
            [only] => Some((*only, name.to_owned())),
            _ => None,
        }
    };
    // a signature with its package-local types (`@T`) and the repository types of other
    // packages (`"path".T`) written `<package index>#T`
    let canon = |signature: &str, package: usize| -> String {
        let local = signature.replace('@', &format!("{package}#"));
        if modules.is_empty() || !local.contains('"') {
            return local;
        }
        let mut out = String::with_capacity(local.len());
        let mut rest = local.as_str();
        while let Some(start) = rest.find('"') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let Some(end) = after.find('"') else {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            };
            let import = &after[..end];
            let tail = &after[end + 1..];
            match (tail.strip_prefix('.'), import_package(import)) {
                (Some(tail), Some(index)) => {
                    out.push_str(&format!("{index}#"));
                    rest = tail;
                }
                _ => {
                    out.push_str(&rest[start..start + end + 2]);
                    rest = tail;
                }
            }
        }
        out.push_str(rest);
        out
    };

    // Types by (package, name): structs, defined types, interfaces; methods by (package, receiver type).
    let mut types: HashMap<(usize, String), Vec<NodeId>> = HashMap::new();
    let mut methods: HashMap<(usize, String), Vec<NodeId>> = HashMap::new();
    // functions without receiver by (package, name)
    let mut functions: HashMap<(usize, String), Vec<NodeId>> = HashMap::new();
    let mut interfaces: Vec<(NodeId, usize)> = Vec::new();
    // the structs with embedded fields (candidates of promoted method sets)
    let mut embedding: Vec<(NodeId, usize)> = Vec::new();
    for (id, n) in graph.iter_nodes() {
        if !(go(n) || is_go_file(n)) || n.node_type == NodeType::CodeFile {
            continue;
        }
        let Some(package) = package_of(n) else { continue };
        let p = &n.properties;
        let Some(name) = p.get_string("name") else { continue };
        match n.node_type {
            NodeType::Class | NodeType::Interface => {
                types.entry((package, name.to_owned())).or_default().push(id);
                if n.node_type == NodeType::Interface {
                    interfaces.push((id, package));
                } else if p.get_string("go_struct_embedded").is_some_and(|e| e != "[]") {
                    embedding.push((id, package));
                }
            }
            NodeType::Type => {
                // An alias denotes another type: its name is still taken in the package.
                types.entry((package, name.to_owned())).or_default().push(id);
            }
            NodeType::Function if p.get_bool("is_signature") != Some(true) && p.get_bool("is_synthetic") != Some(true) => {
                if let Some(receiver) = p.get_string("receiver_type") {
                    methods.entry((package, receiver.to_owned())).or_default().push(id);
                } else if !name.starts_with('<') {
                    functions.entry((package, name.to_owned())).or_default().push(id);
                }
            }
            _ => {}
        }
    }
    embedding.sort();
    let unique_type = |package: usize, name: &str| -> Option<NodeId> {
        match types.get(&(package, name.to_owned())).map(Vec::as_slice) {
            Some([id]) => Some(*id),
            _ => None,
        }
    };
    let node_path = |id: NodeId| -> String {
        graph.get_node(id).ok().and_then(|n| n.properties.get_string("path").map(str::to_owned)).unwrap_or_default()
    };
    let embedded_type = |declaring: NodeId, package: usize, entry: &str| -> Option<(usize, NodeId)> {
        let (target, name) = entry_type(&node_path(declaring), package, entry)?;
        Some((target, unique_type(target, &name)?))
    };

    let mut children: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for (_, e) in graph.iter_edges().filter(|(_, e)| e.edge_type == EdgeType::Contains) {
        children.entry(e.source_id).or_default().push(e.target_id);
    }
    let complete_set = |interface: NodeId, package: usize| {
        interface_set(graph, &children, &embedded_type, &canon, interface, package, &mut Vec::new())
    };
    let unique_method = |package: usize, ty: &str, method: &str| -> Vec<NodeId> {
        methods
            .get(&(package, ty.to_owned()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| graph.get_node(*id).is_ok_and(|m| m.properties.get_string("name") == Some(method)))
            .collect()
    };
    let strings = |node: &codegraph::Node, key: &str| -> Option<Vec<String>> {
        serde_json::from_str(node.properties.get_string(key)?).ok()
    };
    let struct_fields = |node: &codegraph::Node| -> Option<BTreeMap<String, String>> {
        serde_json::from_str(node.properties.get_string("go_struct_fields")?).ok()
    };
    // the selector rule for `member` through the embedded fields of
    // the struct `root` (its own fields and methods are the caller's business). a call that the
    // compiler accepts (`called`) has one candidate at its depth, whatever an unknown type embedded there declares
    let select = |package: usize, root: NodeId, member: &str, called: bool| -> Selection {
        let Ok(node) = graph.get_node(root) else { return Selection::Missing };
        let Some(first) = strings(node, "go_struct_embedded") else { return Selection::Missing };
        let root_path = node_path(root);
        // an embedded field is a field of the struct declaring it (Go depth 0 for the root):
        // `Engine{Group}` has the field `Group`, which hides the method `Group` of `Group` (depth 1)
        if let Some(entry) = first.iter().find(|e| field_name(e) == member) {
            return Selection::Field(entry_type(&root_path, package, entry));
        }
        // (type of the embedded field, the types on the path)
        let mut level: Vec<(Option<TypeKey>, Vec<TypeKey>)> = first
            .iter()
            .map(|e| {
                let target = entry_type(&root_path, package, e);
                (target.clone(), target.into_iter().collect())
            })
            .collect();
        for depth in 1..=MAX_DEPTH {
            if level.is_empty() {
                break;
            }
            let (mut found, mut fields, mut interface_methods, mut unknown) = (Vec::new(), Vec::new(), Vec::new(), false);
            let mut next = Vec::new();
            for (target, path) in &level {
                let Some((pkg, ty)) = target else {
                    unknown = true;
                    continue;
                };
                let Some(id) = unique_type(*pkg, ty) else {
                    unknown = true;
                    continue;
                };
                let Ok(embedded) = graph.get_node(id) else {
                    unknown = true;
                    continue;
                };
                match embedded.node_type {
                    NodeType::Class => {
                        found.extend(unique_method(*pkg, ty, member));
                        if let Some(field) = struct_fields(embedded).and_then(|f| f.get(member).cloned()) {
                            fields.push((!field.is_empty()).then(|| (*pkg, field)));
                        }
                        let embedded_path = node_path(id);
                        for inner in strings(embedded, "go_struct_embedded").unwrap_or_default() {
                            let inner_target = entry_type(&embedded_path, *pkg, &inner);
                            // an embedded field of this type is one of its fields, at this depth
                            if field_name(&inner) == member {
                                fields.push(inner_target.clone());
                            }
                            if inner_target.as_ref().is_some_and(|t| path.contains(t)) {
                                continue;
                            }
                            let mut longer = path.clone();
                            longer.extend(inner_target.clone());
                            next.push((inner_target, longer));
                        }
                    }
                    NodeType::Interface => match complete_set(id, *pkg) {
                        Some(set) => interface_methods.extend(set.get(member).cloned()),
                        None => unknown = true,
                    },
                    // a defined type: its methods only; its underlying fields are not known here
                    NodeType::Type if embedded.properties.get_string("go_declaration_kind") == Some("defined_type") => {
                        let own = unique_method(*pkg, ty, member);
                        if own.is_empty() {
                            unknown = true;
                        }
                        found.extend(own);
                    }
                    _ => unknown = true,
                }
            }
            if unknown && !(called && found.len() + fields.len() + interface_methods.len() == 1) {
                return Selection::Unknown;
            }
            match (found.as_slice(), fields.as_slice(), interface_methods.as_slice()) {
                ([], [], []) => level = next,
                ([only], [], []) => return Selection::Method(*only, depth),
                ([], [only], []) => return Selection::Field(only.clone()),
                ([], [], [only]) => return Selection::InterfaceMethod(only.clone()),
                _ => return Selection::Ambiguous,
            }
        }
        Selection::Missing
    };

    // receiver chains.
    let callers: Vec<NodeId> = graph
        .iter_nodes()
        .filter(|(_, n)| {
            go(n) && n.properties.get_string("unresolved_call_sites").is_some_and(|s| {
                s.contains("\"receiverType\"") || s.contains("\"packageFunction\"") || s.contains("\"qualifier\"")
            })
        })
        .map(|(id, _)| id)
        .collect();
    let mut call_edges = Vec::new();
    let builds = Builds::new(graph);
    // applied after the method sets: the closures above read the graph
    let mut node_updates = Vec::new();
    for caller in callers {
        let node = graph.get_node(caller).unwrap();
        let Some(package) = package_of(node) else { continue };
        let raw = node.properties.get_string("unresolved_call_sites").unwrap().to_owned();
        let sites: Vec<Value> = serde_json::from_str(&raw).unwrap_or_default();
        let mut remaining = Vec::new();
        let mut resolved = Vec::new();
        let mut changed = false;
        let caller_path = node.properties.get_string("path").unwrap_or("").to_owned();
        // the only function `name` (no receiver) of a package, never a
        // name its package also gives a type (`T(x)` converts)
        let package_function = |package: usize, name: &str| -> Option<NodeId> {
            if types.contains_key(&(package, name.to_owned())) {
                return None;
            }
            match functions.get(&(package, name.to_owned())).map(Vec::as_slice) {
                Some([one]) => Some(*one),
                _ => None,
            }
        };
        // or its definitions for several builds
        let package_functions = |package: usize, name: &str| -> Vec<NodeId> {
            if types.contains_key(&(package, name.to_owned())) {
                return Vec::new();
            }
            builds.choose(graph, functions.get(&(package, name.to_owned())).map(Vec::as_slice).unwrap_or_default(), &caller_path)
        };
        for site in &sites {
            if let Some(name) = site["packageFunction"].as_str() {
                // with dot imports, the one function of that name among the package's and the
                // exported ones of the dot-imported repository packages (one outside the repository may declare it)
                if let Some(dots) = site["dotImports"].as_array() {
                    let mut found: Vec<NodeId> = package_function(package, name).into_iter().collect();
                    let mut open = types.contains_key(&(package, name.to_owned()))
                        || functions.get(&(package, name.to_owned())).is_some_and(|l| l.len() > 1);
                    if exported(name) {
                        for dot in dots {
                            let Some(target) = dot.as_str().and_then(import_package) else {
                                open = true;
                                break;
                            };
                            if types.contains_key(&(target, name.to_owned())) || functions.get(&(target, name.to_owned())).is_some_and(|l| l.len() > 1) {
                                open = true;
                            }
                            found.extend(package_function(target, name));
                        }
                    }
                    match (open, found.as_slice()) {
                        (false, [id]) => resolved.push((site.clone(), *id, CALL_RESOLVER, None, 1)),
                        _ => remaining.push(site.clone()),
                    }
                    continue;
                }
                match package_functions(package, name)[..] {
                    [] => remaining.push(site.clone()),
                    ref all => resolved.extend(all.iter().map(|id| (site.clone(), *id, CALL_RESOLVER, None, all.len()))),
                }
                continue;
            }
            if let (Some(import), Some(name)) = (site["importPath"].as_str(), site["method"].as_str()) {
                if site.get("receiverType").is_none() {
                    match import_package(import).filter(|_| exported(name)).map(|target| package_functions(target, name)).unwrap_or_default()[..] {
                        [] => remaining.push(site.clone()),
                        ref all => resolved.extend(all.iter().map(|id| (site.clone(), *id, CALL_RESOLVER, None, all.len()))),
                    }
                    continue;
                }
            }
            let target = site["receiverType"].as_str().map_or(Outcome::Open, |root| {
                (|| -> Option<Outcome> {
                // a qualified type `q.T` through the file's imports
                let mut ty: TypeKey = if root.contains('.') { entry_type(&caller_path, package, root)? } else { (package, root.to_owned()) };
                for field in site["receiverFields"].as_array()? {
                    let field = field.as_str()?;
                    let holder_id = unique_type(ty.0, &ty.1)?;
                    let holder = graph.get_node(holder_id).ok()?;
                    let fields = struct_fields(holder)?;
                    ty = match fields.get(field) {
                        // "" (a field of another type) is no package type: unresolved below.
                        Some(next) => (ty.0, next.clone()),
                        // a promoted field, by the selector rule
                        None => match select(ty.0, holder_id, field, true) {
                            Selection::Field(Some(next)) => next,
                            Selection::Ambiguous => return Some(Outcome::Reason("ambiguous_selector")),
                            Selection::Unknown => return Some(Outcome::Reason("unknown_embedded")),
                            _ => return None,
                        },
                    };
                }
                // The final type is a type of its package; its method of that name is unique.
                let (package, ty) = ty;
                let final_type = unique_type(package, &ty)?;
                let method = site["method"].as_str()?;
                let candidates = unique_method(package, &ty, method);
                Some(match candidates.as_slice() {
                    [id] => Outcome::Edge(*id, CALL_RESOLVER, None),
                    [_, _, ..] => Outcome::Open,
                    // a method of an interface receiver (complete set) is dynamic dispatch
                    [] if graph.get_node(final_type).is_ok_and(|n| n.node_type == NodeType::Interface) => {
                        match complete_set(final_type, package) {
                            Some(set) if set.contains_key(method) => Outcome::Reason("interface_dispatch"),
                            _ => Outcome::Open,
                        }
                    }
                    // a field of the struct itself hides the promotion
                    [] if graph.get_node(final_type).ok().and_then(struct_fields).is_some_and(|f| f.contains_key(method)) => {
                        Outcome::Open
                    }
                    [] => match select(package, final_type, method, true) {
                        Selection::Method(id, depth) => Outcome::Edge(id, PROMOTED_RESOLVER, Some(depth as i64)),
                        Selection::InterfaceMethod(_) => Outcome::Reason("interface_dispatch"),
                        Selection::Field(_) => Outcome::Reason("promoted_field"),
                        Selection::Ambiguous => Outcome::Reason("ambiguous_selector"),
                        Selection::Unknown => Outcome::Reason("unknown_embedded"),
                        Selection::Missing => Outcome::Open,
                    },
                })
                })()
                .unwrap_or(Outcome::Open)
            });
            match target {
                Outcome::Edge(callee, resolver, depth) => resolved.push((site.clone(), callee, resolver, depth, 1)),
                Outcome::Reason(reason) => {
                    let mut site = site.clone();
                    site["reason"] = reason.into();
                    changed = true;
                    remaining.push(site);
                }
                Outcome::Open => remaining.push(site.clone()),
            }
        }
        if resolved.is_empty() && !changed {
            continue;
        }
        for (site, callee, resolver, depth, alternatives) in &resolved {
            let mut props = PropertyMap::new()
                .with("resolver_evidence_version", 1i64)
                .with("resolution_status", "resolved_static")
                .with("resolver", *resolver)
                .with("resolved_by", *resolver)
                .with("is_direct", true)
                .with("binding", site["callee"].as_str().unwrap_or("").to_owned())
                .with("call_site_id", site["callSiteId"].as_str().unwrap_or("").to_owned());
            for (source, destination) in [
                ("line", "call_site_line"),
                ("column", "call_site_column"),
                ("endLine", "call_site_end_line"),
                ("endColumn", "call_site_end_column"),
                ("startByte", "call_site_start_byte"),
                ("endByte", "call_site_end_byte"),
            ] {
                if let Some(value) = site[source].as_i64() {
                    props = props.with(destination, value);
                }
            }
            if let Some(line) = site["nameLine"].as_i64() {
                props = props.with("call_site_line", line);
            }
            if let Some(depth) = depth {
                props = props.with("promoted_depth", *depth);
            }
            if *alternatives > 1 {
                props = crate::watcher::type_flow::alternative_props(props, "cfg_alternative", *alternatives);
            }
            call_edges.push((caller, *callee, props));
        }
        let props = node
            .properties
            .clone()
            .with("go_package_original_sites", raw)
            .with("unresolved_calls", site_names(&remaining))
            .with("unresolved_count", remaining.len() as i64)
            .with("unresolved_call_sites", serde_json::to_string(&remaining).unwrap());
        node_updates.push((caller, props));
    }

    // method sets. (package, name, qualified signature) of each method of each named type.
    let mut method_sets: HashMap<NodeId, HashMap<String, HashSet<String>>> = HashMap::new();
    let mut by_method: HashMap<String, Vec<NodeId>> = HashMap::new();
    for ((package, receiver), ids) in &methods {
        let Some(owner) = unique_type(*package, receiver) else { continue };
        let Ok(owner_node) = graph.get_node(owner) else { continue };
        let named = owner_node.node_type == NodeType::Class
            || (owner_node.node_type == NodeType::Type
                && owner_node.properties.get_string("go_declaration_kind") == Some("defined_type"));
        if !named {
            continue;
        }
        let set = method_sets.entry(owner).or_default();
        for id in ids {
            let Ok(m) = graph.get_node(*id) else { continue };
            let (Some(name), Some(signature)) = (m.properties.get_string("name"), m.properties.get_string("go_method_signature")) else {
                continue;
            };
            set.entry(name.to_owned()).or_default().insert(canon(signature, *package));
        }
    }
    for (owner, set) in &method_sets {
        for signatures in set.values() {
            for signature in signatures {
                by_method.entry(signature.clone()).or_default().push(*owner);
            }
        }
    }
    let mut owner_package: HashMap<NodeId, usize> = method_sets
        .keys()
        .filter_map(|id| graph.get_node(*id).ok().and_then(package_of).map(|p| (*id, p)))
        .collect();
    owner_package.extend(embedding.iter().copied());
    // the canonical signature of the method `name` the struct `owner` gets by promotion
    let promoted_signature = |owner: NodeId, package: usize, name: &str| -> Option<String> {
        let node = graph.get_node(owner).ok()?;
        if struct_fields(node).is_some_and(|f| f.contains_key(name)) {
            return None;
        }
        match select(package, owner, name, false) {
            Selection::Method(id, _) => {
                let method = graph.get_node(id).ok()?;
                Some(canon(method.properties.get_string("go_method_signature")?, package_of(method)?))
            }
            Selection::InterfaceMethod(signature) => Some(signature),
            _ => None,
        }
    };
    let mut implements = Vec::new();
    for (interface, package) in interfaces {
        // the complete set, embedded interfaces of the package included
        let Some(set) = complete_set(interface, package) else { continue };
        let required: Vec<(String, String)> = set.into_iter().collect();
        if required.is_empty() {
            continue;
        }
        let local_only = required.iter().any(|(name, _)| !exported(name));
        let mut candidates: Vec<NodeId> = by_method.get(&required[0].1).cloned().unwrap_or_default();
        // a struct may get the first method by promotion
        candidates.extend(embedding.iter().map(|(id, _)| *id));
        candidates.sort();
        candidates.dedup();
        for candidate in candidates {
            if local_only && owner_package.get(&candidate) != Some(&package) {
                continue;
            }
            let Some(&candidate_package) = owner_package.get(&candidate) else { continue };
            let own = method_sets.get(&candidate);
            // Every interface method present with the identical signature (and no other of that name): its own,
            // else promoted.
            if required.iter().all(|(name, signature)| match own.and_then(|s| s.get(name)) {
                Some(s) => s.len() == 1 && s.contains(signature),
                None => promoted_signature(candidate, candidate_package, name).as_ref() == Some(signature),
            }) {
                implements.push((candidate, interface));
            }
        }
    }
    for (caller, props) in node_updates {
        let _ = graph.update_node_properties(caller, props);
    }
    for (from, to, props) in call_edges {
        let _ = graph.add_edge(from, to, EdgeType::Calls, props);
    }
    for (from, to) in implements {
        let props = PropertyMap::new()
            .with("resolver", IMPLEMENTS_RESOLVER)
            .with("resolved_by", IMPLEMENTS_RESOLVER)
            .with("resolution_status", "resolved_static");
        let _ = graph.add_edge(from, to, EdgeType::Implements, props);
    }
}

fn site_names(sites: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in sites.iter().filter_map(|s| s["callee"].as_str()) {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

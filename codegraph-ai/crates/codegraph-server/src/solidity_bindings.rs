// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! Solidity call sites
//! resolved along the compiler's name lookup. A name is looked up in the function (locals),
//! the contract (its members and the non-private members of its bases), then the file (its
//! declarations and the symbols its imports bring, transitively). Among the functions found,
//! the arguments count and the parameter types as written choose one override chain; its
//! most derived function is the target. A `virtual` function or one without a body may be
//! replaced by a derived contract and stays open (`dynamic_dispatch`); `L.f` of a library,
//! `B.f` of a base, free functions, constructors and non-virtual modifiers are static.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
struct Import {
    path: String,
    all: bool,
    symbols: Vec<(String, String)>,
    namespace: Option<String>,
}

#[derive(Deserialize)]
struct Contract {
    name: String,
    kind: String,
    bases: Vec<String>,
    members: Vec<String>,
    #[serde(default)]
    usings: Vec<Using>,
    #[serde(default)]
    state_types: Vec<(String, String)>,
}

/// a `using … for …` directive (contract or file level).
#[derive(Deserialize, Clone)]
struct Using {
    library: Option<String>,
    #[serde(default)]
    functions: Vec<String>,
    for_type: String,
    #[serde(default)]
    global: bool,
}

/// a struct and its fields' declared types.
#[derive(Deserialize)]
struct StructDef {
    name: String,
    contract: Option<usize>,
    fields: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Function {
    name: String,
    contract: Option<usize>,
    kind: String,
    visibility: String,
    is_virtual: bool,
    params: usize,
    param_types: Vec<String>,
    has_body: bool,
    #[serde(default)]
    returns: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    imports: Vec<Import>,
    contracts: Vec<Contract>,
    functions: Vec<Function>,
    other_names: Vec<String>,
    #[serde(default)]
    usings: Vec<Using>,
    #[serde(default)]
    structs: Vec<StructDef>,
}

struct File {
    path: String,
    model: Model,
    functions: HashMap<usize, NodeId>,
}

/// What a name of a file scope denotes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Decl {
    Contract(usize, usize),
    Free(usize, usize),
    Namespace(usize),
    /// a struct, enum, event, error, constant or user-defined value type
    Other,
    /// brought by an import of a file outside the repository
    Unknown,
}

/// (file, function index)
type Fn = (usize, usize);

struct Index {
    files: Vec<File>,
    by_path: HashMap<String, usize>,
    /// remapping roots: directory of a `remappings.txt` -> its remappings
    remappings: Vec<(String, Vec<(String, String)>)>,
    scope_memo: HashMap<(usize, String), HashSet<Decl>>,
    ancestors_memo: HashMap<(usize, usize), Option<Vec<(usize, usize)>>>,
    /// (name, parameters) of every function member of a contract/interface of the repository.
    member_signatures: HashSet<(String, usize)>,
    /// the written argument types of the next choice among overloads
    arg_types: Vec<String>,
}

fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let joined = parts.join("/");
    if path.starts_with('/') { format!("/{joined}") } else { joined }
}

/// `dir/rest` (`rest` when the directory is the root of relative paths).
fn join(dir: &str, rest: &str) -> String {
    if dir.is_empty() { rest.to_owned() } else { format!("{dir}/{rest}") }
}

fn dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

/// whether a parameter of a type may take an argument of a written type (``: not known): only what
/// the implicit conversions of the language exclude is excluded.
fn takes(param: &str, arg: &str) -> bool {
    let class = |t: &str| {
        if t.ends_with(']') {
            "array"
        } else if t.starts_with("mapping") {
            "mapping"
        } else if t.starts_with("uint") || t.starts_with("int") {
            "number"
        } else if t.starts_with("address") {
            "address"
        } else if t.starts_with("bytes") {
            "bytes"
        } else if matches!(t, "bool" | "string") {
            "word"
        } else {
            "named"
        }
    };
    match (class(param), class(arg)) {
        _ if arg.is_empty() || param == arg => true,
        ("bytes", "word") => arg == "string",
        ("word", "word") => false,
        (p, a) => p == a,
    }
}

impl Index {
    /// The file an import names: relative to the importing file, else through the
    /// remappings of the nearest `remappings.txt` (longest prefix, a `context:` prefix only
    /// under its directory), else relative to that root.
    fn import_target(&self, file: usize, import: &str) -> Option<usize> {
        let from = &self.files[file].path;
        if import.starts_with("./") || import.starts_with("../") {
            return self.by_path.get(&normalize(&join(dir(from), import))).copied();
        }
        let (root, remappings) = self.remappings.iter().filter(|(root, _)| root.is_empty() || from.starts_with(&format!("{root}/"))).max_by_key(|(root, _)| root.len())?;
        let relative = if root.is_empty() { from.as_str() } else { &from[root.len() + 1..] };
        let mut best: Option<(&str, &str)> = None;
        for (prefix, target) in remappings {
            let (context, prefix) = match prefix.split_once(':') {
                Some((c, p)) => (c, p),
                None => ("", prefix.as_str()),
            };
            if !context.is_empty() && !relative.starts_with(context) {
                continue;
            }
            if import.starts_with(prefix) && best.is_none_or(|(p, _)| prefix.len() > p.len()) {
                best = Some((prefix, target));
            }
        }
        let mapped = match best {
            Some((prefix, target)) => format!("{target}{}", &import[prefix.len()..]),
            None => import.to_owned(),
        };
        self.by_path.get(&normalize(&join(root, &mapped))).copied()
    }

    /// The declarations a name denotes in the scope of a file.
    fn scope(&mut self, file: usize, name: &str) -> HashSet<Decl> {
        if let Some(found) = self.scope_memo.get(&(file, name.to_owned())) {
            return found.clone();
        }
        let mut seen = HashSet::new();
        let found = self.scope_walk(file, name, &mut seen);
        self.scope_memo.insert((file, name.to_owned()), found.clone());
        found
    }

    fn scope_walk(&self, file: usize, name: &str, seen: &mut HashSet<(usize, String)>) -> HashSet<Decl> {
        let mut out = HashSet::new();
        if !seen.insert((file, name.to_owned())) {
            return out;
        }
        let model = &self.files[file].model;
        for (i, c) in model.contracts.iter().enumerate() {
            if c.name == name {
                out.insert(Decl::Contract(file, i));
            }
        }
        for (i, f) in model.functions.iter().enumerate() {
            if f.contract.is_none() && f.name == name {
                out.insert(Decl::Free(file, i));
            }
        }
        if model.other_names.iter().any(|n| n == name) {
            out.insert(Decl::Other);
        }
        for import in &model.imports {
            let target = self.import_target(file, &import.path);
            if import.all {
                match target {
                    Some(t) => out.extend(self.scope_walk(t, name, seen)),
                    None => {
                        out.insert(Decl::Unknown);
                    }
                }
            }
            for (alias, original) in &import.symbols {
                if alias == name {
                    match target {
                        Some(t) => out.extend(self.scope_walk(t, original, seen)),
                        None => {
                            out.insert(Decl::Unknown);
                        }
                    }
                }
            }
            if import.namespace.as_deref() == Some(name) {
                out.insert(target.map(Decl::Namespace).unwrap_or(Decl::Unknown));
            }
        }
        out
    }

    /// A path of names (`B`, `N.B`) in the scope of a file: the one declaration it denotes.
    /// A contract also reached through a file outside the repository is still that contract
    /// (two contracts with one name in a scope do not compile).
    fn path(&mut self, file: usize, path: &str) -> Result<Decl, &'static str> {
        let mut segments = path.split('.');
        let mut found = self.scope(file, segments.next().unwrap_or(""));
        for segment in segments {
            let known: Vec<Decl> = found.iter().copied().filter(|d| *d != Decl::Unknown).collect();
            match known.as_slice() {
                [Decl::Namespace(t)] => found = self.scope(*t, segment),
                [] if found.contains(&Decl::Unknown) => return Err("external"),
                [] => return Err("external"),
                _ => return Err("ambiguous"),
            }
        }
        let known: Vec<Decl> = found.iter().copied().filter(|d| *d != Decl::Unknown).collect();
        match known.as_slice() {
            [d @ (Decl::Contract(..) | Decl::Namespace(_) | Decl::Other)] => Ok(*d),
            [] => Err("external"),
            // free functions: overloads, possibly also from outside the repository
            _ if known.iter().all(|d| matches!(d, Decl::Free(..))) => Err("free_function"),
            _ => Err("ambiguous"),
        }
    }

    /// The contract and its bases, transitively; None when a base is outside the
    /// repository.
    fn ancestors(&mut self, file: usize, contract: usize) -> Option<Vec<(usize, usize)>> {
        if let Some(found) = self.ancestors_memo.get(&(file, contract)) {
            return found.clone();
        }
        // a cycle is not valid Solidity: stop it as unknown
        self.ancestors_memo.insert((file, contract), None);
        let mut out = vec![(file, contract)];
        let mut complete = true;
        let bases = self.files[file].model.contracts[contract].bases.clone();
        for base in bases {
            match self.path(file, &base) {
                Ok(Decl::Contract(bf, bc)) => match self.ancestors(bf, bc) {
                    Some(list) => {
                        for a in list {
                            if !out.contains(&a) {
                                out.push(a);
                            }
                        }
                    }
                    None => complete = false,
                },
                _ => complete = false,
            }
        }
        let result = complete.then_some(out);
        self.ancestors_memo.insert((file, contract), result.clone());
        result
    }

    fn function(&self, f: Fn) -> &Function {
        &self.files[f.0].model.functions[f.1]
    }

    /// Members named `name` of a contract and of its bases visible in it: functions (kind
    /// function or modifier as asked) and whether another member has the name.
    fn members(&self, ancestors: &[(usize, usize)], name: &str, kind: &str) -> (Vec<Fn>, bool) {
        let own = ancestors[0];
        let mut functions = Vec::new();
        let mut other = false;
        for &(file, contract) in ancestors {
            let model = &self.files[file].model;
            if model.contracts[contract].members.iter().any(|m| m == name) {
                other = true;
            }
            for (i, f) in model.functions.iter().enumerate() {
                if f.contract != Some(contract) || f.name != name || !matches!(f.kind.as_str(), "function" | "modifier") {
                    continue;
                }
                if f.visibility == "private" && (file, contract) != own {
                    continue;
                }
                if f.kind == kind {
                    functions.push((file, i));
                } else {
                    other = true;
                }
            }
        }
        (functions, other)
    }

    /// One override chain among the candidates with the arguments count: its most derived
    /// function (the one whose contract derives from the contracts of all the others).
    fn choose(&mut self, candidates: &[Fn], args: Option<usize>) -> Result<Fn, &'static str> {
        // an overload that cannot take the written types of the arguments is not the one called
        let known = std::mem::take(&mut self.arg_types);
        let matching: Vec<Fn> = candidates.iter().copied().filter(|f| args.is_none_or(|a| self.function(*f).params == a))
            .filter(|f| Some(known.len()) != args || self.function(*f).param_types.iter().zip(&known).all(|(p, a)| takes(p, a))).collect();
        let Some(first) = matching.first() else { return Err("no_matching_overload") };
        let types = self.function(*first).param_types.clone();
        if matching.iter().any(|f| self.function(*f).param_types != types) {
            return Err("ambiguous");
        }
        if matching.len() == 1 {
            return Ok(matching[0]);
        }
        for &f in &matching {
            let Some(contract) = self.function(f).contract else { return Err("ambiguous") };
            let Some(ancestors) = self.ancestors(f.0, contract) else { continue };
            let covers = matching.iter().all(|g| {
                let c = self.function(*g).contract;
                c.is_some_and(|c| ancestors.contains(&(g.0, c)))
            });
            if covers {
                return Ok(f);
            }
        }
        Err("ambiguous")
    }

    /// The free functions a name denotes in the scope of a file.
    fn free(&mut self, file: usize, name: &str, args: Option<usize>) -> Result<Fn, &'static str> {
        let found = self.scope(file, name);
        if found.contains(&Decl::Unknown) {
            return Err("external");
        }
        let mut candidates = Vec::new();
        for d in &found {
            match d {
                Decl::Free(f, i) => candidates.push((*f, *i)),
                Decl::Contract(..) => return Err("type_conversion"),
                _ => return Err("not_a_function"),
            }
        }
        if candidates.is_empty() {
            return Err("external");
        }
        self.choose(&candidates, args)
    }

    fn constructor(&self, file: usize, contract: usize) -> Result<Fn, &'static str> {
        let model = &self.files[file].model;
        if model.contracts[contract].kind != "contract" {
            return Err("not_a_contract");
        }
        model
            .functions
            .iter()
            .position(|f| f.contract == Some(contract) && f.kind == "constructor")
            .map(|i| (file, i))
            .ok_or("implicit_constructor")
    }

    /// `x.f(…)` with `using L for T` (or `using {f} for T`) in scope (the contract's directives and the
    /// file's): the only function `f` with one parameter more than the arguments among the functions the
    /// directives covering the receiver's declared type attach (`*` covers every type). With an unknown receiver (a
    /// computed value, an inherited state variable) every directive in scope counts, and no contract or interface
    /// of the repository may have a member `f` taking as many arguments (the call could be that member); a receiver
    /// whose type is a contract of the repository with a member `f` is that member's call.
    fn using_target(&mut self, file: usize, contract: Option<usize>, name: &str, args: usize, receiver: Option<&str>) -> Option<Fn> {
        let mut directives: Vec<(usize, Using)> = self.files[file].model.usings.iter().map(|u| (file, u.clone())).collect();
        if let Some(c) = contract {
            directives.extend(self.files[file].model.contracts[c].usings.iter().map(|u| (file, u.clone())));
        }
        // `using … for T global` of an imported file declaring `T` at file level
        for d in self.reachable(file) {
            if d == file {
                continue;
            }
            let model = &self.files[d].model;
            for u in model.usings.iter().filter(|u| u.global && model.other_names.contains(&u.for_type)) {
                directives.push((d, u.clone()));
            }
        }
        let mut candidates: Vec<Fn> = Vec::new();
        for (scope, d) in &directives {
            let scope = *scope;
            if d.for_type != "*" && receiver.is_some_and(|r| r != d.for_type) {
                continue;
            }
            let mut attached: Vec<Fn> = Vec::new();
            let library_functions = |index: &Index, lf: usize, lc: usize, wanted: &str| -> Vec<Fn> {
                if index.files[lf].model.contracts[lc].kind != "library" {
                    return Vec::new();
                }
                index.files[lf]
                    .model
                    .functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.contract == Some(lc) && f.name == wanted && f.kind == "function")
                    .map(|(i, _)| (lf, i))
                    .collect()
            };
            if let Some(library) = &d.library {
                if let Ok(Decl::Contract(lf, lc)) = self.path(scope, library) {
                    attached.extend(library_functions(self, lf, lc, name));
                }
            }
            for path in &d.functions {
                match path.rsplit_once('.') {
                    Some((library, last)) if last == name => {
                        if let Ok(Decl::Contract(lf, lc)) = self.path(scope, library) {
                            attached.extend(library_functions(self, lf, lc, name));
                        }
                    }
                    None if path == name => {
                        for decl in self.scope(scope, name) {
                            if let Decl::Free(ff, fi) = decl {
                                attached.push((ff, fi));
                            }
                        }
                    }
                    _ => {}
                }
            }
            candidates.extend(attached.into_iter().filter(|f| self.function(*f).params == args + 1));
        }
        candidates.sort_unstable();
        candidates.dedup();
        if candidates.is_empty() {
            return None;
        }
        match receiver {
            None if self.member_signatures.contains(&(name.to_owned(), args)) => return None,
            Some(r) => {
                if let Ok(Decl::Contract(cf, cc)) = self.path(file, r) {
                    let ancestors = self.ancestors(cf, cc)?;
                    if !self.members(&ancestors, name, "function").0.is_empty() {
                        return None;
                    }
                }
            }
            None => {}
        }
        self.choose(&candidates, Some(args + 1)).ok()
    }

    /// the files reachable from `file` through repository imports (itself included).
    fn reachable(&self, file: usize) -> Vec<usize> {
        let mut seen = vec![file];
        let mut i = 0;
        while i < seen.len() {
            let f = seen[i];
            for import in &self.files[f].model.imports {
                if let Some(t) = self.import_target(f, &import.path) {
                    if !seen.contains(&t) {
                        seen.push(t);
                    }
                }
            }
            i += 1;
        }
        seen
    }

    /// the one function a static callee (`g`, `L.g`, `B.g`, `N.g`) denotes, virtual or not (an
    /// override keeps the return types).
    fn callee_function(&mut self, file: usize, contract: Option<usize>, name: &str, qualifier: Option<&str>, args: usize) -> Option<Fn> {
        match qualifier {
            None => {
                if let Some(c) = contract {
                    let ancestors = self.ancestors(file, c)?;
                    let (functions, other) = self.members(&ancestors, name, "function");
                    if other {
                        return None;
                    }
                    if !functions.is_empty() {
                        return self.choose(&functions, Some(args)).ok();
                    }
                }
                self.free(file, name, Some(args)).ok()
            }
            Some(q) => {
                if matches!(q.split('.').next(), Some("super" | "this")) {
                    return None;
                }
                match self.path(file, q).ok()? {
                    Decl::Namespace(t) => self.free(t, name, Some(args)).ok(),
                    Decl::Contract(lf, lc) => {
                        let ancestors = self.ancestors(lf, lc)?;
                        let (functions, other) = self.members(&ancestors, name, "function");
                        if other || functions.is_empty() {
                            return None;
                        }
                        self.choose(&functions, Some(args)).ok()
                    }
                    _ => None,
                }
            }
        }
    }

    /// the single declared return type of a function.
    fn return_type(&self, f: Fn) -> Option<String> {
        match self.function(f).returns.as_slice() {
            [t] if !t.is_empty() => Some(t.clone()),
            _ => None,
        }
    }

    /// the one struct `name` (`S` or `C.S`) visible from a contract of a file: the contract and its
    /// bases first, then the file-level structs of the files reachable through imports.
    fn struct_fields(&mut self, file: usize, contract: Option<usize>, name: &str) -> Option<Vec<(String, String)>> {
        let pick = |index: &Index, places: &[(usize, Option<usize>)], s: &str| -> Result<Option<Vec<(String, String)>>, ()> {
            let found: Vec<&StructDef> = places.iter().flat_map(|(f, c)| index.files[*f].model.structs.iter().filter(move |d| d.contract == *c && d.name == s)).collect();
            match found.as_slice() {
                [] => Ok(None),
                [one] => Ok(Some(one.fields.clone())),
                _ => Err(()),
            }
        };
        if let Some((q, s)) = name.rsplit_once('.') {
            let Ok(Decl::Contract(cf, cc)) = self.path(file, q) else { return None };
            return pick(self, &[(cf, Some(cc))], s).ok()?;
        }
        if let Some(c) = contract {
            let ancestors: Vec<(usize, Option<usize>)> = self.ancestors(file, c)?.into_iter().map(|(f, c)| (f, Some(c))).collect();
            if let Some(found) = pick(self, &ancestors, name).ok()? {
                return Some(found);
            }
        }
        let files: Vec<(usize, Option<usize>)> = self.reachable(file).into_iter().map(|f| (f, None)).collect();
        pick(self, &files, name).ok()?
    }

    /// the type of a receiver chain (mapping values, array elements, struct fields, single returns
    /// of uniquely resolved functions); None when a step is unknown or ambiguous.
    fn chain_type(&mut self, file: usize, contract: Option<usize>, chain: &[Value]) -> Option<String> {
        let mut ty: Option<String> = None;
        for step in chain {
            ty = Some(if let Some(name) = step.get("name") {
                match step["type"].as_str() {
                    Some(t) => t.to_owned(),
                    None => self.state_type(file, contract, name.as_str()?)?,
                }
            } else if step.get("index").is_some() {
                let t = ty?;
                if let Some(inner) = t.strip_prefix("mapping(").and_then(|r| r.strip_suffix(')')) {
                    let mut depth = 0i32;
                    let mut split = None;
                    for (i, ch) in inner.char_indices() {
                        match ch {
                            '(' => depth += 1,
                            ')' => depth -= 1,
                            '=' if depth == 0 && inner[i..].starts_with("=>") => {
                                split = Some(i);
                                break;
                            }
                            _ => {}
                        }
                    }
                    inner[split? + 2..].trim().to_owned()
                } else if t.ends_with(']') {
                    t[..t.rfind('[')?].to_owned()
                } else {
                    return None;
                }
            } else if let Some(field) = step["field"].as_str() {
                let fields = self.struct_fields(file, contract, &ty?)?;
                let found: Vec<&(String, String)> = fields.iter().filter(|(n, _)| n == field).collect();
                let [(_, t)] = found[..] else { return None };
                t.clone()
            } else if let Some(cast) = step["call"].as_str().filter(|_| step["args"] == 1).map(|n| step["qualifier"].as_str().map_or(n.to_owned(), |q| format!("{q}.{n}")))
                .filter(|p| matches!(self.path(file, p), Ok(Decl::Contract(..)))) {
                // `Impl(x)`: a value of that contract type
                cast
            } else if let Some(name) = step["call"].as_str() {
                let f = self.callee_function(file, contract, name, step["qualifier"].as_str(), step["args"].as_u64()? as usize)?;
                self.return_type(f)?
            } else if let Some(name) = step["method"].as_str() {
                let t = ty?;
                let args = step["args"].as_u64()? as usize;
                let f = match self.path(file, &t) {
                    Ok(Decl::Contract(cf, cc)) => {
                        let ancestors = self.ancestors(cf, cc)?;
                        let (functions, other) = self.members(&ancestors, name, "function");
                        if other {
                            return None;
                        }
                        self.choose(&functions, Some(args)).ok()?
                    }
                    _ => self.using_target(file, contract, name, args, Some(&t))?,
                };
                self.return_type(f)?
            } else {
                return None;
            });
        }
        ty
    }

    /// the function a call on a value of a contract type runs: the one the type (or a base) declares,
    /// an interface's declaration included.
    fn contract_member(&mut self, file: usize, ty: &str, name: &str, args: usize, types: &[String]) -> Option<Result<Fn, &'static str>> {
        let Ok(Decl::Contract(cf, cc)) = self.path(file, ty) else { return None };
        if self.files[cf].model.contracts[cc].kind == "library" {
            return None;
        }
        let Some(ancestors) = self.ancestors(cf, cc) else { return Some(Err("inherited_or_external")) };
        let (functions, other) = self.members(&ancestors, name, "function");
        if other || functions.is_empty() {
            return Some(Err("not_a_function"));
        }
        self.arg_types = types.to_vec();
        Some(self.choose(&functions, Some(args)))
    }

    /// `super.f(…)`: the most derived function of the bases, when no contract of the repository
    /// derived from this one puts another base with an `f` between them (the linearization of that contract decides).
    fn super_member(&mut self, file: usize, contract: usize, name: &str, args: usize, types: &[String]) -> Result<Fn, &'static str> {
        let own = self.ancestors(file, contract).ok_or("inherited_or_external")?;
        let bases: Vec<(usize, usize)> = own[1..].to_vec();
        let mut functions: Vec<Fn> = Vec::new();
        for base in &bases {
            functions.extend(self.members(std::slice::from_ref(base), name, "function").0.into_iter().filter(|f| self.function(*f).has_body && self.function(*f).visibility != "private"));
        }
        self.arg_types = types.to_vec();
        let target = self.choose(&functions, Some(args))?;
        for f in 0..self.files.len() {
            for c in 0..self.files[f].model.contracts.len() {
                match self.ancestors(f, c) {
                    Some(all) if (f, c) != (file, contract) && all.contains(&(file, contract)) => {
                        for other in all.iter().filter(|a| !own.contains(a)) {
                            let below = self.ancestors(other.0, other.1).is_some_and(|x| x.contains(&(file, contract)));
                            if !below && !self.members(std::slice::from_ref(other), name, "function").0.is_empty() {
                                return Err("dynamic_dispatch");
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(target)
    }

    /// the declared type of a state variable of a contract or of its bases.
    fn state_type(&mut self, file: usize, contract: Option<usize>, name: &str) -> Option<String> {
        let ancestors = self.ancestors(file, contract?)?;
        ancestors.iter().find_map(|(f, c)| self.files[*f].model.contracts[*c].state_types.iter().find(|(n, _)| n == name).map(|(_, t)| t.clone()))
    }

    fn resolve(&mut self, file: usize, site: &Value) -> Result<(Fn, &'static str), &'static str> {
        self.arg_types.clear();
        let types: Vec<String> = site["argTypes"].as_array().map(|a| a.iter().map(|t| t.as_str().unwrap_or("").to_owned()).collect()).unwrap_or_default();
        let name = site["rawCallee"].as_str().unwrap_or("");
        let kind = site["kind"].as_str().unwrap_or("");
        let qualifier = site["qualifier"].as_str();
        let args = site["args"].as_u64().unwrap_or(0) as usize;
        let wanted = (kind != "value").then_some(args);
        let contract = site["contract"].as_u64().map(|c| c as usize);
        // a member call on a value (a computed one, or a plain name that is not a contract or a
        // namespace of the file scope) may be a function a `using` directive attaches
        // a receiver chain gives the type of a computed receiver or of a path rooted at a value
        let chain = site["receiverChain"].as_array().cloned();
        let value_receiver = match (kind, qualifier) {
            ("member", _) => true,
            ("call", Some(q)) if !q.contains('.') && !matches!(q, "super" | "this") => {
                !matches!(self.path(file, q), Ok(Decl::Contract(..) | Decl::Namespace(_)))
            }
            ("call", Some(_)) => chain.is_some(),
            _ => false,
        };
        if value_receiver {
            let deduced = match &chain {
                Some(steps) => self.chain_type(file, contract, steps),
                None => None,
            };
            let inherited = qualifier.filter(|q| !q.contains('.') && site["receiverType"].is_null() && site["local"] != true).and_then(|q| self.state_type(file, contract, q));
            let receiver = deduced.as_deref().or(site["receiverType"].as_str()).or(inherited.as_deref());
            // the result type of a function is named in the scope of its file: a directive here may write it another way
            let single = chain.as_ref().is_some_and(|c| c.len() == 1);
            if let Some(f) = self.using_target(file, contract, name, args, receiver).or_else(|| if single { self.using_target(file, contract, name, args, None) } else { None }) {
                return Ok((f, "solidity_using_v1"));
            }
            if let Some(found) = receiver.and_then(|r| self.contract_member(file, r, name, args, &types)) {
                return found.map(|f| (f, "solidity_contract_type_v1"));
            }
        }
        if site["local"].as_bool().unwrap_or(false) {
            return Err("local_binding");
        }
        let ancestors = match contract {
            Some(c) => self.ancestors(file, c),
            None => Some(Vec::new()),
        };
        match kind {
            "member" => Err("dynamic_dispatch"),
            "new" => {
                let path = match qualifier {
                    Some(q) => format!("{q}.{name}"),
                    None => name.to_owned(),
                };
                match self.path(file, &path)? {
                    Decl::Contract(f, c) => self.constructor(f, c).map(|k| (k, "solidity_constructor_v1")),
                    _ => Err("not_a_contract"),
                }
            }
            "modifier" => {
                if qualifier.is_none() {
                    let Some(ancestors) = &ancestors else { return Err("inherited_or_external") };
                    if !ancestors.is_empty() {
                        let (modifiers, other) = self.members(ancestors, name, "modifier");
                        if !modifiers.is_empty() {
                            let m = self.choose(&modifiers, None)?;
                            let f = self.function(m);
                            return if f.is_virtual || !f.has_body { Err("dynamic_dispatch") } else { Ok((m, "solidity_modifier_v1")) };
                        }
                        if other {
                            return Err("not_a_function");
                        }
                    }
                }
                // a base constructor invoked in a constructor header
                let path = match qualifier {
                    Some(q) => format!("{q}.{name}"),
                    None => name.to_owned(),
                };
                match self.path(file, &path)? {
                    Decl::Contract(f, c) => self.constructor(f, c).map(|k| (k, "solidity_constructor_v1")),
                    _ => Err("not_a_contract"),
                }
            }
            // `value`: a function named without arguments, the only one of its name
            _ => match qualifier {
                None => {
                    if let Some(c) = contract {
                        let Some(ancestors) = &ancestors else { return Err("inherited_or_external") };
                        let (functions, other) = self.members(ancestors, name, "function");
                        if other {
                            return Err("not_a_function");
                        }
                        if !functions.is_empty() {
                            self.arg_types = types.clone();
                            let f = self.choose(&functions, wanted)?;
                            let library = self.files[file].model.contracts[c].kind == "library";
                            let target = self.function(f);
                            return if !target.has_body || (target.is_virtual && !library) {
                                Err("dynamic_dispatch")
                            } else {
                                Ok((f, "solidity_internal_v1"))
                            };
                        }
                    }
                    self.arg_types = types;
                    self.free(file, name, wanted).map(|f| (f, "solidity_internal_v1"))
                }
                Some(q) => {
                    let first = q.split('.').next().unwrap_or("");
                    if let (Some(c), "super") = (contract, q) {
                        return self.super_member(file, c, name, args, &types).map(|f| (f, "solidity_super_v1"));
                    }
                    // `this.f(…)`: a function of the contract that no derived contract can override
                    if let (Some(ancestors), "this") = (ancestors.as_ref().filter(|a| !a.is_empty()), q) {
                        let (functions, other) = self.members(ancestors, name, "function");
                        if other || functions.is_empty() {
                            return Err("not_a_function");
                        }
                        self.arg_types = types;
                        let f = self.choose(&functions, wanted)?;
                        return if self.function(f).is_virtual || !self.function(f).has_body { Err("dynamic_dispatch") } else { Ok((f, "solidity_internal_v1")) };
                    }
                    if matches!(first, "super" | "this") {
                        return Err("dynamic_dispatch");
                    }
                    // a member of the contract (a state variable, a function) named like
                    // the qualifier hides the file scope; A-SOL-1: a base outside the
                    // repository does not define one named like a repository contract
                    if let Some(ancestors) = ancestors.as_ref().filter(|a| !a.is_empty()) {
                        let (functions, other) = self.members(ancestors, first, "function");
                        let (modifiers, _) = self.members(ancestors, first, "modifier");
                        if other || !functions.is_empty() || !modifiers.is_empty() {
                            return Err("member_value");
                        }
                    }
                    match self.path(file, q)? {
                        Decl::Namespace(t) => self.free(t, name, wanted).map(|f| (f, "solidity_internal_v1")),
                        Decl::Contract(lf, lc) => {
                            let kind = self.files[lf].model.contracts[lc].kind.clone();
                            if kind == "library" {
                                let candidates: Vec<Fn> = self.files[lf]
                                    .model
                                    .functions
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, f)| f.contract == Some(lc) && f.name == name && f.kind == "function")
                                    .map(|(i, _)| (lf, i))
                                    .collect();
                                if candidates.is_empty() {
                                    return Err("not_a_function");
                                }
                                self.arg_types = types;
                                return self.choose(&candidates, wanted).map(|f| (f, "solidity_library_v1"));
                            }
                            // `B.f(…)` of a base: B's implementation, without virtual dispatch
                            let derived = ancestors.as_ref().is_some_and(|a| a.contains(&(lf, lc)));
                            if !derived {
                                return Err("external");
                            }
                            let Some(base_ancestors) = self.ancestors(lf, lc) else { return Err("inherited_or_external") };
                            let (functions, other) = self.members(&base_ancestors, name, "function");
                            if other || functions.is_empty() {
                                return Err("not_a_function");
                            }
                            let f = self.choose(&functions, wanted)?;
                            if self.function(f).has_body {
                                Ok((f, "solidity_base_v1"))
                            } else {
                                Err("dynamic_dispatch")
                            }
                        }
                        _ => Err("not_a_function"),
                    }
                }
            },
        }
    }
}

/// `contract C is B, I` — each base the compiler's lookup finds as one
/// contract of the repository gives `Extends` (an interface base of a contract or library: `Implements`); bases
/// outside the repository or ambiguous give nothing. Recomputed on every pass.
fn inheritance(graph: &mut CodeGraph, index: &mut Index, contracts: &HashMap<(String, usize), NodeId>) {
    const RESOLVER: &str = "solidity_inheritance_v1";
    let stale: Vec<_> = graph
        .iter_edges()
        .filter(|(_, e)| e.properties.get_string("resolver") == Some(RESOLVER))
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    let mut edges = Vec::new();
    for file in 0..index.files.len() {
        for contract in 0..index.files[file].model.contracts.len() {
            let Some(&source) = contracts.get(&(index.files[file].path.clone(), contract)) else { continue };
            let bases = index.files[file].model.contracts[contract].bases.clone();
            for (order, base) in bases.iter().enumerate() {
                let Ok(Decl::Contract(bf, bc)) = index.path(file, base) else { continue };
                let Some(&target) = contracts.get(&(index.files[bf].path.clone(), bc)) else { continue };
                let interface_base = index.files[bf].model.contracts[bc].kind == "interface";
                let interface_child = index.files[file].model.contracts[contract].kind == "interface";
                let kind = if interface_base && !interface_child { EdgeType::Implements } else { EdgeType::Extends };
                if source != target {
                    edges.push((source, target, kind, order, base.clone()));
                }
            }
        }
    }
    for (source, target, kind, order, base) in edges {
        let exists = graph
            .get_edges_between(source, target)
            .unwrap_or_default()
            .iter()
            .any(|id| graph.get_edge(*id).is_ok_and(|e| e.edge_type == kind));
        if !exists {
            let _ = graph.add_edge(
                source,
                target,
                kind,
                PropertyMap::new()
                    .with("resolver", RESOLVER)
                    .with("resolved_by", RESOLVER)
                    .with("resolver_evidence_version", 1i64)
                    .with("order", order as i64)
                    .with("binding", base),
            );
        }
    }
}

pub fn resolve(graph: &mut CodeGraph) {
    let mut files: Vec<File> = Vec::new();
    let mut by_path = HashMap::new();
    let mut remappings = Vec::new();
    let mut functions: Vec<(String, usize, NodeId)> = Vec::new();
    let mut contracts: HashMap<(String, usize), NodeId> = HashMap::new();
    let mut callers: Vec<NodeId> = Vec::new();
    for (id, node) in graph.iter_nodes() {
        if node.properties.get_string("language") != Some("solidity") {
            continue;
        }
        let path = node.properties.get_string("path").unwrap_or("").to_owned();
        if node.node_type == NodeType::CodeFile {
            if let Some(m) = node.properties.get_string("solidity_model").and_then(|s| serde_json::from_str::<Model>(s).ok()) {
                by_path.insert(path.clone(), files.len());
                files.push(File { path: path.clone(), model: m, functions: HashMap::new() });
            }
            if let Some(r) = node.properties.get_string("solidity_remappings").and_then(|s| serde_json::from_str::<Vec<(String, String)>>(s).ok()) {
                remappings.push((dir(&path).to_owned(), r));
            }
        }
        if node.node_type == NodeType::Function {
            if let Some(i) = node.properties.get_int("solidity_function") {
                functions.push((path, i as usize, id));
            }
        } else if matches!(node.node_type, NodeType::Class | NodeType::Interface) {
            if let Some(i) = node.properties.get_int("solidity_contract") {
                contracts.insert((path, i as usize), id);
            }
        }
        if node.properties.get_string("unresolved_call_sites").is_some() {
            callers.push(id);
        }
    }
    if files.is_empty() {
        return;
    }
    for (path, i, id) in functions {
        if let Some(&f) = by_path.get(&path) {
            files[f].functions.insert(i, id);
        }
    }
    callers.sort();
    let member_signatures = files
        .iter()
        .flat_map(|f| {
            f.model.functions.iter().filter(|g| {
                g.kind == "function" && g.contract.is_some_and(|c| f.model.contracts[c].kind != "library")
            })
        })
        .map(|g| (g.name.clone(), g.params))
        .collect();
    let mut index = Index { files, by_path, remappings, scope_memo: HashMap::new(), ancestors_memo: HashMap::new(), member_signatures, arg_types: Vec::new() };
    inheritance(graph, &mut index, &contracts);
    if callers.is_empty() {
        return;
    }
    for caller in callers {
        let node = graph.get_node(caller).unwrap().clone();
        let Some(&file) = node.properties.get_string("path").and_then(|p| index.by_path.get(p)) else { continue };
        let sites: Vec<Value> = serde_json::from_str(node.properties.get_string("unresolved_call_sites").unwrap()).unwrap_or_default();
        let mut changed = false;
        let mut remaining = Vec::new();
        for mut site in sites {
            if site["reason"].as_str() != Some("solidity_scope") {
                remaining.push(site);
                continue;
            }
            changed = true;
            let outcome = index.resolve(file, &site).and_then(|(f, resolver)| index.files[f.0].functions.get(&f.1).map(|id| (*id, resolver)).ok_or("external"));
            let (callee, resolver) = match outcome {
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

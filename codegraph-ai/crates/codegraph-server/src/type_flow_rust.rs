// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the Rust rules of the common type-flow pass, called from
//! `type_flow.rs`; the requirement of each rule is in its comment.
use super::*;

/// the value of a Rust block, its final expression; a block-like final expression (`if`,
/// `match`, a block) parses as a statement without `;`.
pub(super) fn rust_block_value<'t>(block: Node<'t>, src: &[u8]) -> Option<Node<'t>> {
    let mut last = named_children(block).into_iter().last()?;
    if last.kind() == "expression_statement" && !text(last, src).trim_end().ends_with(';') {
        last = named_children(last).into_iter().next()?;
    }
    Some(last).filter(|n| (n.kind().ends_with("expression") || matches!(n.kind(), "identifier" | "scoped_identifier")) && n.kind() != "expression_statement")
}

/// The modules and functions around the body of a Rust function, its own name last.
pub(super) fn rust_scope(caller: &GraphNode) -> String {
    let p = &caller.properties;
    if p.get_string("language") != Some("rust") {
        return String::new();
    }
    let (scope, name) = (p.get_string("lexical_scope").unwrap_or(""), p.get_string("name").unwrap_or(""));
    if caller.node_type != NodeType::Function || name.is_empty() {
        scope.to_owned()
    } else if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}

/// the byte ranges of the arguments of an invocation that the macro of the repository evaluates as code
/// of the caller.
pub(super) fn rust_own_macro(facts: &Facts, path: &str, name: &str, line: usize, tree: Node, src: &[u8]) -> Option<Vec<(usize, usize)>> {
    let (shape, ranges) = codegraph_rust::expand::token_tree_shape(tree, src);
    // (the modules of the file around the invocation)
    let mut scope: Vec<&str> = Vec::new();
    let mut n = tree;
    while let Some(parent) = n.parent() {
        if parent.kind() == "mod_item" {
            scope.insert(0, text(parent.child_by_field_name("name")?, src));
        }
        n = parent;
    }
    let tokens = facts.rust_paths.as_ref()?.macro_arguments(path, &scope.join("::"), name, line, &shape)?;
    Some(tokens.into_iter().map(|(from, to)| (ranges[from].0, ranges[to - 1].1)).collect())
}

/// an expression that is a `bool` by its syntax alone.
pub(super) fn rust_boolean(e: Node, src: &[u8]) -> bool {
    match e.kind() {
        "parenthesized_expression" => named_children(e).into_iter().next().is_some_and(|i| rust_boolean(i, src)),
        "boolean_literal" => true,
        "unary_expression" => text(e, src).trim_start().starts_with('!'),
        "binary_expression" => e.child_by_field_name("operator").is_some_and(|o| matches!(text(o, src), "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||")),
        // a predicate method by its name (`node.has_error()`, `x.is_empty()`, `s.contains(…)`)
        "call_expression" => e.child_by_field_name("function").filter(|f| f.kind() == "field_expression").and_then(|f| f.child_by_field_name("field"))
            .is_some_and(|m| { let m = text(m, src); m.starts_with("is_") || m.starts_with("has_") || matches!(m, "contains" | "contains_key" | "starts_with" | "ends_with" | "any" | "all" | "eq" | "ne") }),
        _ => false,
    }
}

/// The paths a `use` argument imports with the name each binds: `a::{b::C, D as E}` → `a::b::C`/`C`, `a::D`/`E`.
pub(super) fn rust_use_paths(arg: &str) -> Vec<(String, String)> {
    let arg: String = arg.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    fn walk(prefix: &str, item: &str, out: &mut Vec<(String, String)>) {
        let item = item.trim();
        if let Some(open) = item.find('{') {
            let head = item[..open].trim().trim_end_matches("::");
            let Some(inner) = item[open + 1..].strip_suffix('}') else { return };
            let base = if prefix.is_empty() { head.to_owned() } else if head.is_empty() { prefix.to_owned() } else { format!("{prefix}::{head}") };
            let (mut depth, mut part) = (0i32, String::new());
            for c in inner.chars().chain(std::iter::once(',')) {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    ',' if depth == 0 => {
                        walk(&base, &std::mem::take(&mut part), out);
                        continue;
                    }
                    _ => {}
                }
                part.push(c);
            }
            return;
        }
        let (path, alias) = match item.split_once(" as ") {
            Some((p, a)) => (p.trim(), a.trim().to_owned()),
            None => (item, item.rsplit("::").next().unwrap_or("").to_owned()),
        };
        if path.is_empty() || path == "*" || path.ends_with("::*") {
            return;
        }
        let full = if prefix.is_empty() { path.to_owned() } else { format!("{prefix}::{path}") };
        out.push((full, alias));
    }
    walk("", &arg, &mut out);
    out
}

/// The library name of the crate rooted at `root` (`[package] name`, `-` as `_`); the directory name otherwise.
pub(super) fn rust_crate_name(root: &str) -> Option<String> {
    let name = rust_manifest_name(root).or_else(|| std::path::Path::new(root).file_name().map(|n| n.to_string_lossy().to_string()))?;
    Some(name.replace('-', "_"))
}

/// the Rust source declares the module `m` (`mod m;`, `pub mod m;`, `pub(crate) mod m { … }`).
pub(super) fn rust_declares_module(src: &[u8], m: &str) -> bool {
    String::from_utf8_lossy(src).lines().any(|l| {
        let l = l.trim_start();
        let l = l.strip_prefix("pub(crate) ").or_else(|| l.strip_prefix("pub(super) ")).or_else(|| l.strip_prefix("pub ")).unwrap_or(l);
        l.strip_prefix("mod ").is_some_and(|rest| {
            let name = rest.trim_start().split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
            name == m
        })
    })
}

/// the file a `#[path = "f.rs"]` attribute gives the module `m` declared in the source (the
/// line right before `mod m;`), relative to the source's folder.
pub(super) fn rust_module_path_attr(src: &[u8], m: &str) -> Option<String> {
    let source = String::from_utf8_lossy(src);
    let lines: Vec<&str> = source.lines().collect();
    let found: Vec<String> = lines.iter().enumerate().filter_map(|(i, l)| {
        let l = l.trim_start();
        let l = l.strip_prefix("pub(crate) ").or_else(|| l.strip_prefix("pub(super) ")).or_else(|| l.strip_prefix("pub ")).unwrap_or(l);
        let rest = l.strip_prefix("mod ")?;
        let name = rest.trim_start().split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
        if name != m || i == 0 {
            return None;
        }
        let attr = lines[i - 1].trim().strip_prefix("#[path")?.trim_start().strip_prefix('=')?.trim();
        Some(attr.strip_suffix(']')?.trim().trim_matches('"').to_owned())
    }).collect();
    let [one] = &found[..] else { return None };
    Some(one.clone())
}

/// The name the code of the crate rooted at `root` is used by: the `[lib] name` of its manifest, else the `[package] name` (`-` as
/// `_`); None without a readable manifest.
pub(super) fn rust_manifest_name(root: &str) -> Option<String> {
    if root.is_empty() {
        return None;
    }
    let manifest = std::fs::read_to_string(std::path::Path::new(root).join("Cargo.toml")).ok()?;
    let name_in = |table: &str| {
        let mut lines = manifest.lines().skip_while(|l| l.trim() != table).skip(1).take_while(|l| !l.trim_start().starts_with('['));
        lines.find(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == "name"))
    };
    let line = name_in("[lib]").or_else(|| name_in("[package]"))?;
    Some(line.split_once('=')?.1.trim().trim_matches('"').replace('-', "_"))
}

/// the header of the Rust method `name` written in `signature`.
pub(super) fn rust_header(signature: &str, name: &str) -> Option<RustHeader> {
    let at = signature.find(&format!("fn {name}"))?;
    let prefix: String = signature[..at].split_whitespace().collect::<Vec<_>>().join("");
    let visibility = if prefix.contains("pub(crate)") {
        "pub(crate)"
    } else if prefix.contains("pub(super)") {
        "pub(super)"
    } else if prefix.contains("pub(in") || prefix.contains("pub(self)") {
        "pub(in)"
    } else if prefix.contains("pub") {
        "pub"
    } else {
        ""
    };
    let rest = &signature[at + 3 + name.len()..];
    // generics before the parameters
    let (mut depth, mut open) = (0i32, None);
    for (i, c) in rest.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            '(' if depth == 0 => {
                open = Some(i);
                break;
            }
            _ => {}
        }
    }
    let params = &rest[open? + 1..];
    let (mut depth, mut end) = (0i32, params.len());
    for (i, c) in params.char_indices() {
        match c {
            '(' | '<' | '[' => depth += 1,
            ')' if depth == 0 => {
                end = i;
                break;
            }
            ')' | '>' | ']' => depth -= 1,
            ',' if depth == 0 => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let first: String = params[..end].split_whitespace().collect::<Vec<_>>().join(" ");
    let receiver = match first.as_str() {
        "self" | "mut self" => Some(0),
        f if f.starts_with('&') && f.ends_with(" self") || f == "&self" => {
            let inner = f.trim_start_matches('&').trim_end_matches("self").trim();
            let inner = inner.split_whitespace().filter(|w| !w.starts_with('\'')).collect::<Vec<_>>();
            match inner.as_slice() {
                [] => Some(1),
                ["mut"] => Some(2),
                _ => None,
            }
        }
        _ => None,
    };
    Some(RustHeader { visibility: visibility.to_owned(), receiver })
}

impl<'a> Eval<'a> {
    /// the repository type a Rust expression must have from its syntactic place: the struct of
    /// a `..base` update, or the written type of a `let`.
    pub(super) fn rust_expected_type(&self, expr: Node) -> Option<TypeFact> {
        let parent = expr.parent()?;
        let written = match parent.kind() {
            "base_field_initializer" => {
                let list = parent.parent().filter(|l| l.kind() == "field_initializer_list")?;
                let st = list.parent().filter(|s| s.kind() == "struct_expression")?;
                text(st.child_by_field_name("name")?, self.src).to_owned()
            }
            "let_declaration" if parent.child_by_field_name("value").is_some_and(|v| v.id() == expr.id()) => {
                text(parent.child_by_field_name("type")?, self.src).to_owned()
            }
            _ => return None,
        };
        let ty = self.resolved(parse_type(&written)?)?;
        if !ty.wraps.is_empty() {
            return None;
        }
        let simple = if ty.is_self { self.owner.clone()? } else { ty.name.clone() };
        let unique = self.facts.types.get(&(Family::Rust, simple)).is_some_and(|all| all.len() == 1);
        let t = self.resolve_type(&ty)?;
        if unique {
            return Some(t);
        }
        // among homonyms the struct must be the one visible here: `Self` (the impl's own type, of this crate), a
        // path written from this crate, a struct of this file, or the one a `use` of this file imports
        let here = !t.crate_root.is_empty() && t.crate_root == self.ctx.crate_root;
        if ty.is_self || written.trim_start().starts_with("crate::") || written.trim_start().starts_with("super::") || written.trim_start().starts_with("self::") {
            return here.then_some(t);
        }
        if written.contains("::") {
            return None;
        }
        match self.rust_use_head(expr, &ty.name).as_deref() {
            None => (t.path == self.ctx.path).then_some(t),
            Some("crate" | "self" | "super") => here.then_some(t),
            Some(krate) => {
                let all = self.facts.types.get(&(Family::Rust, ty.name.clone()))?;
                let theirs: Vec<&TypeFact> = all.iter().filter(|x| rust_crate_name(&x.crate_root).is_some_and(|n| n == krate)).collect();
                (theirs.len() == 1).then(|| theirs[0].clone())
            }
        }
    }

    /// The first segment of the path a `use` declaration of the enclosing items binds `name` to (`use a::b::{C, D}`
    /// → `a` for `C`), when exactly one does.
    pub(super) fn rust_use_head(&self, at: Node, name: &str) -> Option<String> {
        let mut heads = Vec::new();
        let mut n = at;
        while let Some(parent) = n.parent() {
            for child in named_children(parent) {
                if child.kind() != "use_declaration" {
                    continue;
                }
                let Some(arg) = child.child_by_field_name("argument") else { continue };
                for (path, alias) in rust_use_paths(text(arg, self.src)) {
                    if alias == name {
                        heads.push(path.split("::").next().unwrap_or("").to_owned());
                    }
                }
            }
            n = parent;
        }
        heads.dedup();
        (heads.len() == 1).then(|| heads.pop()).flatten()
    }

    /// a call in a macro argument by path or name: `T::f`/`Self::f` (a type in scope),
    /// `crate::m::T::f` (RS-CRATEPATH-001), `m::f`/`crate::a::m::f`/`krate::m::f` (the single function `f` of a file
    /// `m.rs`/`m/mod.rs` of that crate: the caller's for `crate`/`self`, a bare or `use`d module, the crate named by
    /// the head or by the `use`), `f()` (the single function of the caller's file, when nothing local is named `f`).
    pub(super) fn rust_macro_path(&self, call: Node) -> Option<Decision> {
        match shape(self.ctx.family, call, self.src)? {
            Shape::Free { name, arity } => {
                // a `fn` item of a block around the call, nearer than any binding of the name
                if let Some(m) = self.rust_block_item(&name, call) {
                    return Some(Decision::Edge(m.id, "file_function"));
                }
                if !matches!(self.find_decl(&name, call), Lookup::Missing) {
                    return None;
                }
                // what the name denotes where the call is, by the module tree and the `use`s
                if let Some(found) = self.rust_path_decision(&name) {
                    return Some(found);
                }
                let here: Vec<&MethodFact> = self.facts.functions.get(&(Family::Rust, name.clone()))?.iter()
                    .filter(|m| m.path == self.ctx.path && !m.is_signature && m.arity.is_none_or(|a| a == arity)).collect();
                if here.is_empty() {
                    // the function brought in by the single `use` of the name in scope
                    let mut imported = Vec::new();
                    let mut n = call;
                    while let Some(parent) = n.parent() {
                        for child in named_children(parent).into_iter().filter(|c| c.kind() == "use_declaration") {
                            let Some(arg) = child.child_by_field_name("argument") else { continue };
                            imported.extend(rust_use_paths(text(arg, self.src)).into_iter().filter(|(_, alias)| *alias == name).map(|(path, _)| path));
                        }
                        // (an inline module does not see the `use`s around it)
                        if parent.kind() == "mod_item" {
                            break;
                        }
                        n = parent;
                    }
                    imported.dedup();
                    let [path] = &imported[..] else { return None };
                    let (qualifier, original) = path.rsplit_once("::")?;
                    return self.rust_module_function(qualifier, original, arity, call);
                }
                let [m] = here[..] else { return None };
                Some(Decision::Edge(m.id, "file_function"))
            }
            Shape::Path { qualifier, name, arity } => {
                let segments: Vec<&str> = qualifier.split("::").map(str::trim).collect();
                let last = *segments.last()?;
                if qualifier.contains('<') || last.is_empty() {
                    return None;
                }
                if last == "Self" || last.starts_with(|c: char| c.is_ascii_uppercase()) {
                    let t = self.rust_path_owner(&qualifier)?;
                    // a trait's method called by path is decided by its first argument
                    if t.is_interface {
                        return None;
                    }
                    let m = self.lookup_call(&t, &name, Some(arity), true, call)?;
                    return Some(Decision::Edge(m.id, "static_member"));
                }
                if !matches!(self.find_decl(segments[0], call), Lookup::Missing) {
                    return None;
                }
                self.rust_module_function(&qualifier, &name, arity, call)
            }
            _ => None,
        }
    }

    /// the single function `name` of the module `qualifier` (`crate::a::m`, `self::m`, `m`, a
    /// `use`d module, `krate::m`).
    pub(super) fn rust_module_function(&self, qualifier: &str, name: &str, arity: usize, call: Node) -> Option<Decision> {
        {
            {
                let segments: Vec<&str> = qualifier.split("::").map(str::trim).collect();
                let last = *segments.last()?;
                if qualifier.contains('<') || last.is_empty() || matches!(last, "crate" | "self" | "super") {
                    return None;
                }
                let name = name.to_owned();
                if let Some(found) = self.rust_path_decision(&format!("{}::{name}", segments.join("::"))) {
                    return Some(found);
                }
                let head = segments[0];
                let krate: Option<String> = match head {
                    "crate" | "self" => None,
                    "super" => return None,
                    _ if segments.len() == 1 => match self.rust_use_head(call, head) {
                        Some(h) if !matches!(h.as_str(), "crate" | "self" | "super") => Some(h),
                        _ => None,
                    },
                    // a repository crate by its manifest name; a module of the caller's crate otherwise
                    _ => self.facts.functions.get(&(Family::Rust, name.clone()))?.iter()
                        .any(|m| rust_manifest_name(&m.crate_root).as_deref() == Some(head)).then(|| head.to_owned()),
                };
                // the module segments (the crate head left out) are the tail of the file's path: `a/m.rs`, `a/m/mod.rs`
                let modules: Vec<&str> = if matches!(head, "crate" | "self") || krate.as_deref() == Some(head) && segments.len() > 1 {
                    segments[1..].to_vec()
                } else {
                    segments.clone()
                };
                let module_file = |p: &str| {
                    let p = p.strip_suffix("/mod.rs").map(|d| format!("{d}.rs")).unwrap_or_else(|| p.to_owned());
                    !modules.is_empty() && p.ends_with(&format!("/{}.rs", modules.join("/")))
                };
                let found: Vec<&MethodFact> = self.facts.functions.get(&(Family::Rust, name))?.iter().filter(|m| {
                    !m.is_signature && m.arity.is_none_or(|a| a == arity) && module_file(&m.path) && match &krate {
                        None => !m.crate_root.is_empty() && m.crate_root == self.ctx.crate_root,
                        Some(k) => rust_manifest_name(&m.crate_root).as_deref() == Some(k.as_str()),
                    }
                }).collect();
                let [m] = found[..] else { return None };
                Some(Decision::Edge(m.id, "module_function"))
            }
        }
    }

    /// the type a path `crate::m::T` / `self::T` / `super::T` (the caller's crate) or
    /// `krate::m::T` (the repository crate with that manifest name) names: the single type `T` of that crate.
    pub(super) fn rust_crate_path_type(&self, path: &str) -> Option<TypeFact> {
        let path = path.trim().trim_start_matches("::");
        if path.contains('<') {
            return None;
        }
        let segments: Vec<&str> = path.split("::").map(str::trim).collect();
        let (head, name) = (*segments.first()?, *segments.last()?);
        if segments.len() < 2 || !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        // the module tree first; what it gives to an alias is no type
        if let Some(found) = self.rust_declared(&Ty { qualifier: segments.join("::"), ..Ty::named(name) }, &self.ctx.path, &self.scope) {
            return found;
        }
        let all = self.facts.types.get(&(Family::Rust, name.to_owned()))?;
        let in_crate: Vec<&TypeFact> = match head {
            "crate" | "self" | "super" => all.iter().filter(|t| !t.crate_root.is_empty() && t.crate_root == self.ctx.crate_root).collect(),
            // `m::T` with `mod m;` declared in the caller's file: a type of that module's file or folder
            m if rust_declares_module(self.src, m) => {
                let file = std::path::Path::new(&self.ctx.path);
                let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let dir = file.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
                // `#[path = "f.rs"] mod m;`: the file named, in the caller's folder
                if let Some(attr) = rust_module_path_attr(self.src, m) {
                    let one = format!("{dir}/{attr}");
                    all.iter().filter(|t| t.crate_root == self.ctx.crate_root && t.path == one).collect()
                } else {
                    let base = if matches!(stem.as_str(), "main" | "lib" | "mod") { dir } else { format!("{dir}/{stem}") };
                    let (one, folder) = (format!("{base}/{m}.rs"), format!("{base}/{m}/"));
                    all.iter().filter(|t| t.crate_root == self.ctx.crate_root && (t.path == one || t.path.starts_with(&folder))).collect()
                }
            }
            // (a library does not see itself by its name; its other targets do, through the module tree above)
            krate => all.iter().filter(|t| t.crate_root != self.ctx.crate_root && rust_manifest_name(&t.crate_root).as_deref() == Some(krate)).collect(),
        };
        let [t] = in_crate[..] else { return None };
        Some(t.clone())
    }

    /// the first segment of the top-level `use` that brings an unqualified type name into the
    /// caller's file (`tree_sitter` for `use tree_sitter::{Node, Tree};`); None for another file or no single import.
    pub(super) fn rust_file_use_head(&self, ty: &Ty, path: &str) -> Option<String> {
        if self.ctx.family != Family::Rust || path != self.ctx.path || ty.qualifier.contains("::") {
            return None;
        }
        let mut memo = self.memo.borrow_mut();
        let uses = memo.rust_uses.get_or_insert_with(|| {
            let mut uses: HashMap<String, Option<String>> = HashMap::new();
            let source = String::from_utf8_lossy(self.src);
            let modules: HashSet<&str> = source.lines().filter_map(|l| {
                let l = l.trim_start();
                let l = l.strip_prefix("pub ").or_else(|| l.strip_prefix("pub(crate) ")).unwrap_or(l);
                l.strip_prefix("mod ").map(|m| m.trim_end_matches([';', '{', ' ']))
            }).collect();
            let mut lines = source.lines();
            while let Some(line) = lines.next() {
                let Some(rest) = line.strip_prefix("use ").or_else(|| line.strip_prefix("pub use ")).or_else(|| line.strip_prefix("pub(crate) use ")) else { continue };
                let mut arg = rest.to_owned();
                while !arg.contains(';') {
                    let Some(next) = lines.next() else { break };
                    arg.push_str(next);
                }
                let arg = arg.split(';').next().unwrap_or("").trim().trim_start_matches("::");
                for (full, alias) in rust_use_paths(arg) {
                    let head = full.split("::").next().unwrap_or("").to_owned();
                    let entry = uses.entry(alias).or_insert_with(|| Some(head.clone()));
                    if entry.as_deref() != Some(head.as_str()) {
                        *entry = None;
                    }
                }
            }
            uses.retain(|_, head| head.as_deref().is_some_and(|h| !matches!(h, "crate" | "self" | "super") && !modules.contains(h)));
            uses
        });
        uses.get(&ty.name).cloned().flatten()
    }

    /// among methods of one probing level, the single inherent one wins over trait impl methods
    /// with the same receiver kind (rustc probes inherent methods first at each autoref step), if the caller can
    /// access it (an inaccessible inherent method yields to the trait).
    pub(super) fn rust_inherent_first(&self, found: &[MethodFact]) -> Option<MethodFact> {
        let inherent: Vec<&MethodFact> = found.iter().filter(|m| !m.rust_trait_impl).collect();
        let [m] = inherent[..] else { return None };
        let receiver = m.rust_header.as_ref()?.receiver?;
        if !found.iter().all(|o| o.rust_header.as_ref().is_some_and(|h| h.receiver == Some(receiver))) {
            return None;
        }
        let accessible = match m.rust_header.as_ref()?.visibility.as_str() {
            "pub" => true,
            "pub(crate)" => !m.crate_root.is_empty() && m.crate_root == self.ctx.crate_root,
            // private: the caller's file, when it declares no inline module (where privacy stops)
            "" => m.path == self.ctx.path && !String::from_utf8_lossy(self.src).lines().any(|l| {
                let l = l.trim_start();
                let l = l.strip_prefix("pub(crate) ").or_else(|| l.strip_prefix("pub(super) ")).or_else(|| l.strip_prefix("pub ")).unwrap_or(l);
                l.strip_prefix("mod ").is_some_and(|r| r.contains('{'))
            }),
            _ => false,
        };
        if !accessible {
            return None;
        }
        // the inherent impl covers every instance of the type: `impl T`/`impl<A> T<A>` without bounds or `where`
        // (an impl for `T<u8>` leaves a `T<u16>` receiver to the trait)
        let line = m.line?;
        let general = self.with_parsed(&m.path, |root, src| {
            let func = function_at_line(root, line)?;
            let mut n = func.parent()?;
            while n.kind() != "impl_item" {
                n = n.parent()?;
            }
            if n.child_by_field_name("trait").is_some() || named_children(n).iter().any(|c| c.kind() == "where_clause") {
                return Some(false);
            }
            let params: Vec<Node> = n.child_by_field_name("type_parameters").map(named_children).unwrap_or_default();
            if params.iter().any(|p| p.kind() != "type_identifier" && p.kind() != "lifetime") {
                return Some(false);
            }
            let names: Vec<&str> = params.iter().map(|p| text(*p, src)).collect();
            let ty = n.child_by_field_name("type")?;
            Some(match ty.kind() {
                "type_identifier" | "scoped_type_identifier" => true,
                "generic_type" => ty.child_by_field_name("type_arguments").is_some_and(|args| {
                    named_children(args).iter().all(|a| names.contains(&text(*a, src)))
                }),
                _ => false,
            })
        })?;
        general.then(|| m.clone())
    }

    /// the written bounds of the type parameter `name` of the enclosing items (`<T: A + B>`,
    /// `where T: A`), or None when `name` is not a type parameter there.
    pub(super) fn rust_bounds(&self, name: &str, at: Node) -> Option<Vec<String>> {
        let mut found = false;
        let mut bounds = Vec::new();
        let mut n = at;
        while let Some(parent) = n.parent() {
            if matches!(parent.kind(), "function_item" | "impl_item" | "trait_item" | "function_signature_item") {
                for child in named_children(parent) {
                    if !matches!(child.kind(), "type_parameters" | "where_clause") {
                        continue;
                    }
                    for item in named_children(child) {
                        let written = text(item, self.src);
                        let written = written.trim();
                        let (head, rest) = match written.split_once(':') {
                            Some((h, r)) if !r.starts_with(':') => (h.trim(), r),
                            _ => (written, ""),
                        };
                        if head == name {
                            found = true;
                            bounds.extend(split_top(rest, '+').into_iter().map(|b| b.trim().to_owned())
                                .filter(|b| !b.is_empty() && !b.starts_with('\'') && !b.starts_with('?')));
                        }
                    }
                }
            }
            n = parent;
        }
        found.then_some(bounds)
    }

    /// a collection written with placeholders (`Vec<_>`, `HashMap<_, _>`) filled by
    /// `iterator.collect()`: the item of the iterator, read where the iterator's item was written.
    pub(super) fn rust_collected(&self, written: &Ty, value: Node, depth: usize) -> Option<Ty> {
        let name = written.name.as_str();
        let is_map = MAPS.contains(&name);
        if !is_map && !SEQUENCES.contains(&name) {
            return None;
        }
        let function = value.child_by_field_name("function").filter(|f| value.kind() == "call_expression" && f.kind() == "field_expression")?;
        if text(function.child_by_field_name("field")?, self.src) != "collect" {
            return None;
        }
        let iter = self.type_of(function.child_by_field_name("value")?, depth)?;
        if !iter.wraps.is_empty() || !ITERATORS.contains(&iter.name.as_str()) {
            return None;
        }
        let item = Self::item_text(&iter)?;
        let args = if is_map { tuple_parts(item.trim()).filter(|p| p.len() == 2)? } else { vec![item] };
        Some(Ty { args, at: Some(iter.at.clone().unwrap_or_else(|| self.here())), ..Ty::named(name) })
    }

    /// `opt.map(|x| e)` is `Option<type of e>`, `opt.and_then(|x| e)` the type of `e` (an
    /// `Option`), likewise for `Result`; `it.map(|x| e)` iterates the type of `e`, `filter_map`/`flat_map` the
    /// content of its `Option`. Only a closure whose body types to a repository type decides.
    pub(super) fn rust_combinator(&self, ty: &Ty, name: &str, call: Node, depth: usize) -> Option<Ty> {
        if !matches!(name, "map" | "and_then" | "filter_map" | "flat_map" | "find_map") {
            return None;
        }
        let args = named_children(call.child_by_field_name("arguments")?);
        let [closure] = args[..] else { return None };
        // `opt.map(T::f)` / `res.map(krate::T::f)`: the result of the named associated function
        if closure.kind() == "scoped_identifier" && name == "map"
            && matches!(ty.wraps.first().map(String::as_str), Some("Option" | "Result")) {
            let mut out = self.rust_named_fn_result(closure, call)?;
            out.wraps.insert(0, ty.wraps[0].clone());
            return Some(out);
        }
        if closure.kind() != "closure_expression" {
            return None;
        }
        let body = closure.child_by_field_name("body")?;
        let body = if body.kind() == "block" { rust_block_value(body, self.src)? } else { body };
        let top = ty.wraps.first().map(String::as_str);
        match (top, name) {
            // a `LockResult`/`TryLockResult` maps like a `Result`
            (Some("Option" | "Result" | "LockResult" | "TryLockResult"), "map") => {
                let mut out = self.type_of(body, depth + 1)?;
                if out.name != TUPLE {
                    out.node?;
                }
                out.wraps.insert(0, top?.to_owned());
                Some(out)
            }
            (Some("Option" | "Result"), "and_then") => {
                let out = self.type_of(body, depth + 1)?;
                (out.node.is_some() && out.wraps.first().map(String::as_str) == top).then_some(out)
            }
            (None, "map" | "filter_map" | "flat_map") if ITERATORS.contains(&ty.name.as_str()) || SEQUENCES.contains(&ty.name.as_str()) => {
                let mut out = self.type_of(body, depth + 1)?;
                // `flat_map(|x| x.items.iter())` iterates the items of the body
                if name == "flat_map" && out.wraps.is_empty() && (ITERATORS.contains(&out.name.as_str()) || SEQUENCES.contains(&out.name.as_str())) {
                    let at = out.at.clone().unwrap_or_else(|| self.here());
                    return Some(Self::iterator(Self::item_text(&out)?, Some(at)));
                }
                if name != "map" {
                    if out.wraps.first().map(String::as_str) != Some("Option") {
                        return None;
                    }
                    out.wraps.remove(0);
                }
                if !out.wraps.is_empty() {
                    return None;
                }
                if out.name == TUPLE {
                    return Some(Self::iterator(format!("({})", out.args.join(", ")), out.at.clone()));
                }
                let node = out.node?;
                Some(Self::iterator(format!("#node:{node}:{}", out.name), None))
            }
            _ => None,
        }
    }

    /// the result of the associated function a path names (`T::f`, `krate::m::T::f`), taking one
    /// argument, with `T` a repository type.
    pub(super) fn rust_named_fn_result(&self, path: Node, call: Node) -> Option<Ty> {
        let qualifier = text(path.child_by_field_name("path")?, self.src);
        let f = text(path.child_by_field_name("name")?, self.src);
        if !qualifier.rsplit("::").next()?.trim().starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let t = self.rust_path_owner(qualifier)?;
        let method = self.returning_call(&t, f, Some(1), true, call)?;
        let out = self.returned(&method, &t)?;
        out.node?;
        Some(out)
    }

    /// the first call after `value` (in the enclosing function) that passes `&mut name` to a
    /// repository free function whose parameter there is written `&mut Vec<T>` gives `Vec<T>`.
    pub(super) fn rust_vec_from_use(&self, name: &str, value: Node) -> Option<Ty> {
        let mut func = value;
        while !matches!(func.kind(), "function_item" | "closure_expression") {
            func = func.parent()?;
        }
        let mut calls = Vec::new();
        let mut stack = vec![func.child_by_field_name("body")?];
        while let Some(n) = stack.pop() {
            if n.kind() == "call_expression" && n.start_byte() > value.end_byte() {
                calls.push(n);
            }
            stack.extend(named_children(n));
        }
        calls.sort_by_key(|c| c.start_byte());
        for call in calls {
            let Some(arguments) = call.child_by_field_name("arguments") else { continue };
            let args = named_children(arguments);
            let Some(i) = args.iter().position(|a| a.kind() == "reference_expression" && text(*a, self.src).replace(' ', "") == format!("&mut{name}")) else { continue };
            // every repository function or method taking `&mut v` agrees on its type: the first with a written
            // `&mut Vec<T>` that types decides
            let function = match shape(Family::Rust, call, self.src) {
                Some(Shape::Free { name: callee, arity }) if matches!(self.find_decl(&callee, call), Lookup::Missing) => self.free_function(&callee, Some(arity)),
                Some(Shape::Method { receiver, name: method, arity }) => self.type_of(receiver, 2).filter(|t| t.wraps.is_empty())
                    .and_then(|t| self.resolve_type(&t)).and_then(|t| self.lookup_call(&t, &method, Some(arity), false, call)),
                _ => None,
            };
            let Some(function) = function else { continue };
            let Some(written) = self.rust_param_written(&function, i) else { continue };
            let Some(bare) = written.trim().strip_prefix("&mut").map(str::trim) else { continue };
            let Some(ty) = parse_type(bare).filter(|t| t.name == "Vec" && t.args.len() == 1 && t.wraps.is_empty()) else { continue };
            // `&'a Command` / `&mut Item` → the referenced type
            let mut element = ty.args[0].trim().trim_start_matches('&').trim_start();
            if element.starts_with('\'') {
                element = element.split_once(char::is_whitespace).map_or("", |(_, r)| r).trim_start();
            }
            let element = element.strip_prefix("mut ").unwrap_or(element).trim();
            if let Some(found) = self.typed_text(&format!("Vec<{element}>"), &function.place()).filter(|t| t.args.first().is_some_and(|a| self.typed_text(a, &t.at.clone().unwrap_or_else(|| self.here())).is_some_and(|e| e.node.is_some()))) {
                return Some(found);
            }
        }
        None
    }

    /// the value of the single assignment `name = e` in the block of the nearest `let name;`
    /// (no type, no value) before `at`.
    pub(super) fn rust_late_assignment<'t>(&self, name: &str, at: Node<'t>) -> Option<Node<'t>> {
        let mut n = at;
        while let Some(parent) = n.parent() {
            if parent.kind() == "block" {
                let lets: Vec<Node> = named_children(parent).into_iter()
                    .filter(|c| c.kind() == "let_declaration" && c.start_byte() < at.start_byte())
                    .filter(|c| c.child_by_field_name("pattern").is_some_and(|p| p.kind() == "identifier" && text(p, self.src) == name))
                    .collect();
                if let Some(decl) = lets.last() {
                    if decl.child_by_field_name("value").is_some() || decl.child_by_field_name("type").is_some() {
                        return None;
                    }
                    let mut found = Vec::new();
                    let mut stack = vec![parent];
                    while let Some(x) = stack.pop() {
                        if x.kind() == "assignment_expression" && x.start_byte() > decl.end_byte()
                            && x.child_by_field_name("left").is_some_and(|l| l.kind() == "identifier" && text(l, self.src) == name) {
                            found.push(x.child_by_field_name("right")?);
                        }
                        // a closure or nested item is another scope
                        if !matches!(x.kind(), "closure_expression" | "function_item") || x.id() == parent.id() {
                            stack.extend(named_children(x));
                        }
                    }
                    let [value] = found[..] else { return None };
                    return Some(value);
                }
            }
            if matches!(parent.kind(), "function_item" | "closure_expression") {
                return None;
            }
            n = parent;
        }
        None
    }

    /// `let mut v = Vec::new();` followed (in the enclosing function) by `v.push(e)` calls whose
    /// every `e` has one type (a repository type, or a tuple of typed components): `Vec` of that type.
    pub(super) fn rust_vec_from_push(&self, name: &str, value: Node, depth: usize) -> Option<Ty> {
        let mut func = value;
        while !matches!(func.kind(), "function_item" | "closure_expression") {
            func = func.parent()?;
        }
        let mut pushed = Vec::new();
        let mut stack = vec![func.child_by_field_name("body")?];
        while let Some(n) = stack.pop() {
            if n.kind() == "call_expression" && n.start_byte() > value.end_byte() {
                if let Some(Shape::Method { receiver, name: method, arity: 1 }) = shape(Family::Rust, n, self.src) {
                    if matches!(method.as_str(), "push" | "push_back" | "push_front" | "insert") && receiver.kind() == "identifier" && text(receiver, self.src) == name {
                        pushed.push(named_children(n.child_by_field_name("arguments")?).into_iter().next()?);
                    }
                }
            }
            stack.extend(named_children(n));
        }
        let mut element: Option<String> = None;
        for arg in pushed {
            // the pushed value must not be read from the vector itself
            if text(arg, self.src).contains(name) {
                return None;
            }
            let t = self.type_of(arg, depth + 1)?;
            if !t.wraps.is_empty() {
                return None;
            }
            let written = if t.name == TUPLE {
                format!("({})", t.args.join(", "))
            } else {
                format!("#node:{}:{}", t.node?, t.name)
            };
            match &element {
                None => element = Some(written),
                Some(e) if *e == written => {}
                Some(_) => return None,
            }
        }
        Some(Ty { args: vec![element?], at: Some(self.here()), ..Ty::named("Vec") })
    }

    /// the result of a call to a generic Rust function or method (`fn nearest<'m, T>(&self, p:
    /// &Path, map: &'m HashMap<PathBuf, T>) -> Option<(&'m Path, &'m T)>`): each type parameter of the written result
    /// bound by matching a written parameter type against the argument's type (`T`, `&T`, `W<T>` with the wrappers of
    /// the argument, `C<…, T, …>` with the same collection); a parameter left unbound, or bound twice differently → None.
    pub(super) fn rust_generic_result(&self, m: &MethodFact, call: Node, depth: usize) -> Option<Ty> {
        if self.ctx.family != Family::Rust {
            return None;
        }
        let written = m.return_type.clone()?;
        let (generics, params) = self.rust_fn_signature(m)?;
        let mentions = |text: &str, g: &str| text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == g);
        let used: Vec<&String> = generics.iter().filter(|g| mentions(&written, g)).collect();
        if used.is_empty() {
            return None;
        }
        let args = call_arguments(call)?;
        if args.len() != params.len() {
            return None;
        }
        let mut bound: HashMap<String, String> = HashMap::new();
        for (param, arg) in params.iter().zip(args) {
            if !generics.iter().any(|g| mentions(param, g)) {
                continue;
            }
            let Some(ty) = self.type_of(arg, depth + 1) else { continue };
            self.rust_unify(param, &ty, &generics, &mut bound)?;
        }
        if used.iter().any(|g| !bound.contains_key(*g)) {
            return None;
        }
        // substitute whole words of the written result
        let mut out = String::new();
        let mut word = String::new();
        for c in written.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
                continue;
            }
            out.push_str(bound.get(&word).map_or(word.as_str(), String::as_str));
            word.clear();
            out.push(c);
        }
        self.typed_text(out.trim_end(), &m.place())
    }

    /// binds the type parameters a written parameter type mentions to the parts of `ty`.
    pub(super) fn rust_unify(&self, written: &str, ty: &Ty, generics: &[String], bound: &mut HashMap<String, String>) -> Option<()> {
        let mut bind = |g: &str, text: String| -> Option<()> {
            match bound.get(g) {
                Some(old) if *old != text => None,
                _ => {
                    bound.insert(g.to_owned(), text);
                    Some(())
                }
            }
        };
        let w = parse_type(written)?;
        if generics.contains(&w.name) && w.args.is_empty() {
            // `T`, `&T`, `Option<T>`: the argument under the same wrappers
            if ty.wraps.len() < w.wraps.len() || ty.wraps[..w.wraps.len()] != w.wraps[..] {
                return None;
            }
            let rest = Ty { wraps: ty.wraps[w.wraps.len()..].to_vec(), ..ty.clone() };
            return bind(&w.name, self.portable(&rest)?);
        }
        // `&[T]` takes a `&Vec<T>` (deref coercion)
        let same = w.name == ty.name || w.name == "[]" && ty.name == "Vec";
        if !same || w.wraps != ty.wraps || w.args.len() != ty.args.len() {
            return None;
        }
        let at = ty.at.clone().unwrap_or_else(|| self.here());
        for (wa, ta) in w.args.iter().zip(&ty.args) {
            let wa = parse_type(wa).filter(|t| generics.contains(&t.name) && t.args.is_empty() && t.wraps.is_empty());
            let Some(wa) = wa else { continue };
            let text = match self.typed_text(ta, &at) {
                Some(t) => self.portable(&t)?,
                None => ta.trim().to_owned(),
            };
            bind(&wa.name, text)?;
        }
        Some(())
    }

    /// The type parameter names (lifetimes and consts left out) and the written parameter types (`self` left out) of
    /// a Rust function.
    pub(super) fn rust_fn_signature(&self, m: &MethodFact) -> Option<(Vec<String>, Vec<String>)> {
        let line = m.line?;
        self.with_parsed(&m.path, |root, src| {
            let func = function_at_line(root, line)?;
            let generics: Vec<String> = func.child_by_field_name("type_parameters").map(|list| named_children(list).into_iter().filter_map(|p| match p.kind() {
                "type_identifier" => Some(text(p, src).to_owned()),
                "constrained_type_parameter" | "optional_type_parameter" | "type_parameter" => {
                    p.child_by_field_name("left").or_else(|| p.child_by_field_name("name")).or_else(|| named_children(p).into_iter().next())
                        .filter(|n| n.kind() == "type_identifier").map(|n| text(n, src).to_owned())
                }
                _ => None,
            }).collect()).unwrap_or_default();
            let params: Vec<String> = named_children(func.child_by_field_name("parameters")?).into_iter()
                .filter(|p| p.kind() == "parameter").filter_map(|p| p.child_by_field_name("type")).map(|t| text(t, src).trim().to_owned()).collect();
            Some((generics, params))
        })
    }

    /// The written type of the `i`-th parameter (`self` excluded) of a Rust function.
    pub(super) fn rust_param_written(&self, m: &MethodFact, i: usize) -> Option<String> {
        let line = m.line?;
        let mut cache = self.decl_files.borrow_mut();
        if !cache.files.contains_key(&m.path) {
            if cache.order.len() >= CACHE_FILES {
                let old = cache.order.remove(0);
                cache.files.remove(&old);
            }
            cache.order.push(m.path.clone());
            let parsed = parse(Family::Rust, &m.path);
            cache.files.insert(m.path.clone(), parsed);
        }
        let source = cache.files.get(&m.path)?.as_ref()?;
        let func = function_at_line(source.tree.root_node(), line)?;
        let parameters: Vec<Node> = named_children(func.child_by_field_name("parameters")?).into_iter().filter(|p| p.kind() == "parameter").collect();
        Some(text(parameters.get(i)?.child_by_field_name("type")?, &source.bytes).trim().to_owned())
    }

    /// a `match` with an arm `P(x) => x` (typed through the scrutinee).
    pub(super) fn rust_match_binds(&self, expr: Node) -> bool {
        let Some(body) = expr.child_by_field_name("body") else { return false };
        named_children(body).into_iter().filter(|a| a.kind() == "match_arm").any(|arm| {
            let (Some(pattern), Some(value)) = (arm.child_by_field_name("pattern"), arm.child_by_field_name("value")) else { return false };
            let pattern = named_children(pattern).into_iter().next().unwrap_or(pattern);
            pattern.kind() == "tuple_struct_pattern" && value.kind() == "identifier"
        })
    }

    /// the type every branch value has (a block by its final expression);
    /// a diverging branch (`panic!`, `unreachable!`, `todo!`, `unimplemented!`, `return`, `continue`, `break`) is left
    /// out; `None` branches agree with `Option` branches.
    pub(super) fn rust_branches_type(&self, branches: Vec<Node>, depth: usize) -> Option<Ty> {
        let src = self.src;
        let mut found: Option<Ty> = None;
        let mut empty = false;
        for branch in branches {
            let mut last = branch;
            if last.kind() == "block" {
                last = named_children(last).into_iter().last()?;
                // a block-like final expression (`match`, `if`) is parsed as a statement without `;`
                if last.kind() == "expression_statement" && !text(last, src).trim_end().ends_with(';') {
                    last = named_children(last).into_iter().next()?;
                }
            }
            if matches!(last.kind(), "return_expression" | "continue_expression" | "break_expression")
                || last.kind() == "macro_invocation" && last.child_by_field_name("macro").is_some_and(|m| matches!(text(m, src), "panic" | "unreachable" | "todo" | "unimplemented")) {
                continue;
            }
            let last = Some(last).filter(|n| (n.kind().ends_with("expression") || matches!(n.kind(), "identifier" | "scoped_identifier")) && n.kind() != "expression_statement")?;
            if text(last, src) == "None" {
                empty = true;
                continue;
            }
            let ty = self.type_of(last, depth + 1)?;
            match &found {
                None => found = Some(ty),
                Some(t) if t.node.is_some() && t.node == ty.node && t.wraps == ty.wraps => {}
                // (tuples of the same components: `(&self.a, true)`, `(&self.b, false)`)
                Some(t) if t.name == TUPLE && ty.name == TUPLE && t.args == ty.args && t.wraps == ty.wraps => {}
                Some(_) => return None,
            }
        }
        if empty && found.as_ref().is_some_and(|t| t.wraps.first().map(String::as_str) != Some("Option")) {
            return None;
        }
        found
    }

    /// the written field types of the tuple variant `variant` of a Rust enum.
    pub(super) fn rust_variant_fields(&self, t: &TypeFact, variant: &str) -> Option<Vec<String>> {
        self.rust_with_variant(t, variant, |v, src| {
            let list = v.child_by_field_name("body").filter(|b| b.kind() == "ordered_field_declaration_list")?;
            let mut cursor = list.walk();
            let types: Vec<String> = list.children_by_field_name("type", &mut cursor).map(|t| text(t, src).to_owned()).collect();
            (!types.is_empty()).then_some(types)
        })
    }

    /// the kind of the body of the variant `variant` of a Rust enum (`""` for a unit variant).
    pub(super) fn rust_variant_kind(&self, t: &TypeFact, variant: &str) -> Option<String> {
        self.rust_with_variant(t, variant, |v, _| Some(v.child_by_field_name("body").map_or(String::new(), |b| b.kind().to_owned())))
    }

    pub(super) fn rust_with_variant<R>(&self, t: &TypeFact, variant: &str, f: impl FnOnce(Node, &[u8]) -> Option<R>) -> Option<R> {
        let mut cache = self.decl_files.borrow_mut();
        if !cache.files.contains_key(&t.path) {
            if cache.order.len() >= CACHE_FILES {
                let old = cache.order.remove(0);
                cache.files.remove(&old);
            }
            cache.order.push(t.path.clone());
            let parsed = parse(Family::Rust, &t.path);
            cache.files.insert(t.path.clone(), parsed);
        }
        let source = cache.files.get(&t.path)?.as_ref()?;
        let item = class_at(Family::Rust, source.tree.root_node(), &source.bytes, t).filter(|i| i.kind() == "enum_item")?;
        let body = item.child_by_field_name("body")?;
        let v = named_children(body).into_iter().find(|v| v.kind() == "enum_variant" && v.child_by_field_name("name").is_some_and(|n| text(n, &source.bytes) == variant))?;
        f(v, &source.bytes)
    }

    /// `E::V`, `E::V(…)`, `E::V { … }`, `Self::V…` as a value: the repository enum `E` when it
    /// declares a variant `V` of that shape (a unit, tuple or struct variant).
    pub(super) fn rust_variant_value(&self, expr: Node) -> Option<Ty> {
        let (path, shape) = match expr.kind() {
            "scoped_identifier" => (expr, ""),
            "call_expression" => (expr.child_by_field_name("function").filter(|f| f.kind() == "scoped_identifier")?, "ordered_field_declaration_list"),
            "struct_expression" => (expr.child_by_field_name("name").filter(|f| f.kind() == "scoped_type_identifier")?, "field_declaration_list"),
            _ => return None,
        };
        let qualifier = text(path.child_by_field_name("path")?, self.src);
        let variant = text(path.child_by_field_name("name")?, self.src);
        if qualifier.contains('<') || !variant.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let last = qualifier.rsplit("::").next()?.trim();
        if !last.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let t = self.rust_path_owner(qualifier)?;
        if self.rust_variant_kind(&t, variant)? != shape {
            return None;
        }
        Some(Ty { node: Some(t.id), ..Ty::named(&t.name) })
    }

    /// the `EnumVariant` node of `E::V(…)`: the enum `E` is the unique repository enum the path names
    /// it declares `V` as a tuple variant with a single node, and no associated function of
    /// that name is declared for it.
    pub(super) fn rust_variant_constructor(&self, call: Node, name: &str) -> Option<Decision> {
        let ty = self.rust_variant_value(call)?;
        let enum_id = ty.node?;
        let t = self.resolve_type(&ty)?;
        if self.lookup(&t, name, None, true).is_some() {
            return None;
        }
        match self.facts.enum_variants.get(&(enum_id, name.to_owned()))?.as_slice() {
            [variant] => Some(Decision::Edge(*variant, "variant_constructor")),
            _ => None,
        }
    }

    /// `V(…)` with `V` bound by the single `use …::E::V` (or `as V`) of the enclosing scopes
    /// and by nothing local constructs the tuple variant `V` of the unique repository enum `E` the path names.
    pub(super) fn rust_imported_variant(&self, call: Node) -> Option<Decision> {
        let Some(Shape::Free { name, .. }) = shape(Family::Rust, call, self.src) else { return None };
        if !matches!(self.find_decl(&name, call), Lookup::Missing) {
            return None;
        }
        let mut imported = Vec::new();
        let mut n = call;
        while let Some(parent) = n.parent() {
            for child in named_children(parent).into_iter().filter(|c| c.kind() == "use_declaration") {
                let Some(arg) = child.child_by_field_name("argument") else { continue };
                imported.extend(rust_use_paths(text(arg, self.src)).into_iter().filter(|(_, alias)| *alias == name).map(|(path, _)| path));
            }
            if parent.kind() == "mod_item" {
                break;
            }
            n = parent;
        }
        imported.dedup();
        // `use Kind::*;`
        if imported.is_empty() {
            let (t, variant) = self.rust_glob_variant(&name, call)?;
            return match self.facts.enum_variants.get(&(t.id, variant))?.as_slice() {
                [v] => Some(Decision::Edge(*v, "imported_variant")),
                _ => None,
            };
        }
        let [path] = &imported[..] else { return None };
        let (qualifier, variant) = path.rsplit_once("::")?;
        let segments: Vec<&str> = qualifier.split("::").map(str::trim).collect();
        let last = *segments.last()?;
        if qualifier.contains('<') || last == "Self" || !last.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let t = if segments.len() == 1 {
            self.resolve_type(&self.resolved(parse_type(qualifier)?)?)?
        } else {
            self.rust_crate_path_type(qualifier)?
        };
        if self.lookup(&t, variant, None, true).is_some() {
            return None;
        }
        match self.facts.enum_variants.get(&(t.id, variant.to_owned()))?.as_slice() {
            [v] => Some(Decision::Edge(*v, "imported_variant")),
            _ => None,
        }
    }

    /// the `fn name` item declared in a block around the call when no binding of `name` (a
    /// `let` before the call, a parameter) is met first going outwards: Rust looks a path up block by block, and an
    /// item of an inner block hides a binding of an outer one.
    pub(super) fn rust_block_item(&self, name: &str, call: Node) -> Option<MethodFact> {
        if self.ctx.family != Family::Rust {
            return None;
        }
        let mut n = call;
        while let Some(parent) = n.parent() {
            if matches!(parent.kind(), "function_item" | "closure_expression") {
                return None;
            }
            // `for name in …`, `if let P(name) = …`, `while let …`, `P(name) => …` bind the name inside (conservatively,
            // any identifier of the pattern or condition)
            let binder = match parent.kind() {
                "for_expression" | "match_arm" => parent.child_by_field_name("pattern"),
                "if_expression" | "while_expression" => parent.child_by_field_name("condition"),
                _ => None,
            };
            if binder.is_some_and(|b| identifiers(b, self.src).iter().any(|i| i == name)) {
                return None;
            }
            if parent.kind() == "block" {
                let children = named_children(parent);
                let items: Vec<&Node> = children.iter().filter(|c| c.kind() == "function_item" && c.child_by_field_name("name").is_some_and(|i| text(i, self.src) == name)).collect();
                let bound = children.iter().any(|c| c.kind() == "let_declaration" && c.start_byte() < call.start_byte()
                    && c.child_by_field_name("pattern").is_some_and(|p| identifiers(p, self.src).iter().any(|b| b == name)));
                if bound {
                    return None;
                }
                if let [item] = items[..] {
                    let line = item.start_position().row + 1;
                    let all = self.facts.functions.get(&(Family::Rust, name.to_owned()))?;
                    let found: Vec<&MethodFact> = all.iter().filter(|m| m.path == self.ctx.path && m.line == Some(line) && !m.is_signature).collect();
                    let [m] = found[..] else { return None };
                    return Some(m.clone());
                }
                if !items.is_empty() {
                    return None;
                }
            }
            n = parent;
        }
        None
    }

    /// among several functions `name` of the caller's file, the `fn` item of the nearest block
    /// around the call (a nested `fn` is visible only in its block).
    pub(super) fn rust_nested_function(&self, name: &str, call: Node) -> Option<MethodFact> {
        if self.ctx.family != Family::Rust {
            return None;
        }
        let all = self.facts.functions.get(&(Family::Rust, name.to_owned()))?;
        let here: Vec<&MethodFact> = all.iter().filter(|m| !m.is_signature && m.path == self.ctx.path).collect();
        if here.len() < 2 {
            return None;
        }
        let mut n = call;
        while let Some(parent) = n.parent() {
            // an `impl`/trait body is no scope of free functions
            if parent.kind() == "declaration_list" && parent.parent().is_some_and(|p| matches!(p.kind(), "impl_item" | "trait_item")) {
                n = parent;
                continue;
            }
            if matches!(parent.kind(), "block" | "source_file" | "declaration_list") {
                let items: Vec<Node> = named_children(parent).into_iter()
                    .filter(|c| c.kind() == "function_item" && c.child_by_field_name("name").is_some_and(|i| text(i, self.src) == name)).collect();
                if !items.is_empty() {
                    let [item] = items[..] else { return None };
                    let line = item.start_position().row + 1;
                    let found: Vec<&MethodFact> = here.iter().copied().filter(|m| m.line == Some(line)).collect();
                    let [m] = found[..] else { return None };
                    return Some(m.clone());
                }
            }
            n = parent;
        }
        None
    }

    /// The last module of the one path of this crate a top-level `use` of the file imports `name` from, unrenamed.
    pub(super) fn rust_use_module(&self, name: &str, file: &str) -> Option<String> {
        self.with_parsed(file, |root, src| {
            let mut from: Vec<String> = Vec::new();
            for item in named_children(root).into_iter().filter(|i| i.kind() == "use_declaration") {
                let Some(arg) = item.child_by_field_name("argument") else { continue };
                from.extend(rust_use_paths(text(arg, src)).into_iter().filter(|(_, alias)| alias == name).map(|(path, _)| path));
            }
            from.sort();
            from.dedup();
            let [path] = &from[..] else { return None };
            let segments: Vec<&str> = path.split("::").map(str::trim).collect();
            if segments.last() != Some(&name) || !matches!(segments.first(), Some(&"crate" | &"super" | &"self")) {
                return None;
            }
            segments.get(segments.len().checked_sub(2)?).filter(|m| !matches!(**m, "crate" | "super" | "self")).map(|m| (*m).to_owned())
        })
    }

    /// a Rust type alias (`type N = X;` at the top of a file) written as `N` in the file that
    /// declares it or `use`s it, or as `m::N` / `super::m::N` / `crate::m::N` (the file `m.rs`/`m/mod.rs` of the same
    /// crate): the aliased type, resolved in the alias's file, under the written wrappers. Generic aliases are left out.
    /// (for a file outside the module tree; the whole written path must be the end of the file's)
    pub(super) fn rust_alias_by_file(&self, ty: &Ty, at: &(String, String)) -> Option<Ty> {
        if self.ctx.family != Family::Rust || !ty.args.is_empty() || !ty.name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let modules = |q: &str| -> Vec<String> {
            q.split("::").map(str::trim).filter(|s| !s.is_empty() && !matches!(*s, "crate" | "self" | "super")).map(str::to_owned).collect()
        };
        let module_file = |modules: &[String]| -> Option<String> {
            modules.last()?;
            let m = modules.join("/");
            let found: Vec<&String> = self.facts.rust_files.iter()
                .filter(|(p, root)| **root == at.1 && (p.ends_with(&format!("/{m}.rs")) || p.ends_with(&format!("/{m}/mod.rs"))))
                .map(|(p, _)| p).collect();
            let [one] = found[..] else { return None };
            Some(one.clone())
        };
        let written = ty.qualifier.strip_suffix(ty.name.as_str()).unwrap_or("").trim_end_matches(':');
        let mut files: Vec<String> = Vec::new();
        if written.is_empty() {
            files.push(at.0.clone());
        } else {
            files.push(module_file(&modules(written))?);
        }
        for _ in 0..2 {
            let file = files.last()?.clone();
            let found = self.with_parsed(&file, |root, src| {
                let items = named_children(root);
                let aliases: Vec<String> = items.iter().filter(|i| i.kind() == "type_item" && i.child_by_field_name("type_parameters").is_none()
                    && i.child_by_field_name("name").is_some_and(|n| text(n, src) == ty.name))
                    .filter_map(|i| i.child_by_field_name("type")).map(|t| text(t, src).to_owned()).collect();
                if let [one] = &aliases[..] {
                    return Some(Ok(one.clone()));
                }
                if !aliases.is_empty() {
                    return None;
                }
                // a `use` of the name in that file: the module it comes from
                let mut from: Vec<String> = Vec::new();
                for item in items.iter().filter(|i| i.kind() == "use_declaration") {
                    let Some(arg) = item.child_by_field_name("argument") else { continue };
                    from.extend(rust_use_paths(text(arg, src)).into_iter().filter(|(_, alias)| *alias == ty.name).map(|(path, _)| path));
                }
                from.dedup();
                let [path] = &from[..] else { return None };
                let (q, original) = path.rsplit_once("::")?;
                (original == ty.name).then(|| Err(q.to_owned()))
            })?;
            match found {
                Ok(aliased) => {
                    let mut out = parse_type(&aliased)?;
                    if out.name == ty.name {
                        return None;
                    }
                    let mut wraps = ty.wraps.clone();
                    wraps.extend(out.wraps);
                    out.wraps = wraps;
                    return self.placed(out, &(file, at.1.clone()));
                }
                Err(q) => {
                    let next = module_file(&modules(&q))?;
                    if files.contains(&next) {
                        return None;
                    }
                    files.push(next);
                }
            }
        }
        None
    }

    /// `x.m()` with `x` of an unknown type, where every method `m` of the repository is in the
    /// caller's file: the declaration of a trait and a single implementation of it for a type that is not a
    /// repository type (an extension trait of a library type, `impl Kind for Node<'_>`): that implementation.
    pub(super) fn rust_local_extension(&self, name: &str, call: Node) -> Option<MethodFact> {
        let all = self.facts.rust_by_name.get(name)?;
        if all.iter().any(|(_, _, m)| m.path != self.ctx.path) {
            return None;
        }
        // the trait's own declaration (a repository trait of this file) is not a target
        let is_trait = |owner: &str| self.facts.types.get(&(Family::Rust, owner.to_owned()))
            .is_some_and(|l| l.iter().any(|t| t.is_interface && t.path == self.ctx.path));
        let bodies: Vec<&(String, bool, MethodFact)> = all.iter().filter(|(o, imp, m)| !m.is_signature && (*imp || !is_trait(o))).collect();
        let [(owner, true, m)] = bodies[..] else { return None };
        // the implementing type is a library type: no repository type of that name, or the file imports the name
        // from a crate that is not one of the repository's (`use tree_sitter::Node;`)
        if let Some(homonyms) = self.facts.types.get(&(Family::Rust, owner.clone())) {
            let head = self.rust_use_head(call, owner)?;
            if matches!(head.as_str(), "crate" | "self" | "super")
                || homonyms.iter().any(|t| rust_crate_name(&t.crate_root).is_none_or(|c| c == head)) {
                return None;
            }
        }
        Some(m.clone())
    }
}

/// RS-05: how a Rust file names the types of other files.
#[derive(Default)]
pub(super) struct RustNames {
    /// the last segment of every path written in the file, and the names its `use` declarations bring in
    names: HashSet<String>,
    /// the full paths each imported name stands for (several under `cfg`)
    pub(super) paths: HashMap<String, Vec<String>>,
    /// the modules the file declares
    pub(super) modules: HashSet<String>,
    /// a `use …::*` of a module that may be the repository's
    glob: bool,
}

impl<'a> Eval<'a> {
    /// R2-RS-01: the types among `declared` (homonyms of `ty`) that the written path of `ty` can lead to from the file `path`: its
    /// first segment is a module of the crate, an import followed to its path, a crate of the repository or a type; its last
    /// one the module (or the enum) that declares the type or re-exports it.
    pub(super) fn rust_qualified(&self, ty: &Ty, path: &str, crate_root: &str, declared: &[TypeFact]) -> Vec<TypeFact> {
        let written: Vec<String> = strip_groups(&ty.qualifier).split("::").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        let Some((_, modules)) = written.split_last().filter(|(_, m)| !m.is_empty()) else { return declared.to_vec() };
        let names = self.rust_names(path);
        let known = |name: &str| self.facts.rust_files.values().any(|root| rust_crate_name(root).as_deref() == Some(name));
        let relative = |s: &str| matches!(s, "crate" | "self" | "super");
        // the first segment, through the imports of the file
        let mut expanded: Vec<Vec<String>> = Vec::new();
        match names.paths.get(&modules[0]).filter(|_| !relative(&modules[0]) && !names.modules.contains(&modules[0])) {
            Some(all) => for full in all {
                expanded.push(full.split("::").map(|s| s.trim().to_owned()).chain(modules[1..].iter().cloned()).collect());
            },
            None => expanded.push(modules.to_vec()),
        }
        let mut out: Vec<TypeFact> = Vec::new();
        for modules in expanded {
            let head = modules[0].as_str();
            if matches!(head, "std" | "core" | "alloc" | "proc_macro" | "test") && !names.modules.contains(head) && !known(head) {
                continue;
            }
            let rest: Vec<&str> = modules.iter().map(String::as_str).filter(|s| !relative(s)).collect();
            let in_crate = |t: &TypeFact| crate_root.is_empty() || t.crate_root.is_empty() || t.crate_root == crate_root;
            let (pool, rest): (Vec<&TypeFact>, &[&str]) = if !relative(head) && known(head) && !names.modules.contains(head) {
                (declared.iter().filter(|t| rust_crate_name(&t.crate_root).as_deref() == Some(head)).collect(), &rest[1..])
            } else if !relative(head) && !names.modules.contains(head) && !self.facts.rust_files.keys().any(|f| f.ends_with(&format!("/{head}.rs")) || f.contains(&format!("/{head}/"))) {
                // (a path that starts outside the repository: a module of the same name is still one, `grep::searcher::Searcher`)
                (declared.iter().collect(), &rest[..])
            } else {
                (declared.iter().filter(|t| in_crate(t)).collect(), &rest[..])
            };
            let Some(module) = rest.last() else {
                out.extend(pool.into_iter().cloned());
                continue;
            };
            // `E::V`: a path through a type is judged by the type's own rules
            if self.facts.types.contains_key(&(Family::Rust, (*module).to_owned())) {
                out.extend(pool.into_iter().cloned());
                continue;
            }
            let of_module = |file: &str| file.ends_with(&format!("/{module}.rs")) || file.contains(&format!("/{module}/"));
            let files: Vec<&String> = self.facts.rust_files.keys().filter(|f| of_module(f)).collect();
            let inline = |file: &str| self.rust_names(file).modules.contains(*module);
            let mut found: Vec<TypeFact> = pool.iter().filter(|t| of_module(&t.path) || !t.path.is_empty() && inline(&t.path)).map(|t| (*t).clone()).collect();
            if found.is_empty() {
                // re-exported by the module (`pub use other::T;`, a glob), or a module this pass cannot place
                let brings = files.iter().any(|f| {
                    let of = self.rust_names(f);
                    of.paths.contains_key(&ty.name) || of.glob
                });
                // `pub use other_crate::T;` in the module
                let from: Vec<String> = files.iter().flat_map(|f| self.rust_names(f).paths.get(&ty.name).cloned().unwrap_or_default())
                    .filter_map(|p| p.split("::").next().map(|h| h.trim().to_owned())).filter(|h| known(h)).collect();
                if !from.is_empty() {
                    out.extend(declared.iter().filter(|t| rust_crate_name(&t.crate_root).is_some_and(|c| from.contains(&c))).cloned());
                    continue;
                }
                let placed = !files.is_empty() || names.modules.contains(*module) || relative(head) || known(head);
                if brings || files.is_empty() && placed {
                    found = pool.iter().map(|t| (*t).clone()).collect();
                }
            }
            out.extend(found);
        }
        out.sort_by_key(|t| t.id);
        out.dedup_by_key(|t| t.id);
        out
    }

    /// `x` in `*x` is written a reference: `self` of `&self`, a parameter `x: &T`.
    pub(super) fn rust_reference(&self, x: Node) -> bool {
        let name = text(x, self.src);
        if x.kind() == "self" {
            let mut n = x;
            while let Some(p) = n.parent() {
                if p.kind() == "function_item" {
                    return p.child_by_field_name("parameters").map(named_children).unwrap_or_default().iter()
                        .any(|q| q.kind() == "self_parameter" && text(*q, self.src).starts_with('&'));
                }
                n = p;
            }
            return false;
        }
        matches!(self.find_decl(name, x), Lookup::Found(Decl { ty: Some(ref t), .. }) if t.trim_start().starts_with('&'))
    }

    pub(super) fn rust_name_seen(&self, name: &str, path: &str) -> bool {
        let seen = self.rust_names(path);
        // (a file that could not be read decides nothing)
        seen.glob || seen.names.contains(name) || seen.names.is_empty()
    }

    pub(super) fn rust_names(&self, path: &str) -> std::rc::Rc<RustNames> {
        let seen = self.decl_files.borrow().rust_names.get(path).cloned();
        seen.unwrap_or_else(|| {
            let source = if path == self.ctx.path { String::from_utf8_lossy(self.src).into_owned() } else { std::fs::read_to_string(path).unwrap_or_default() };
            let mut out = RustNames::default();
            for (at, _) in source.match_indices("::") {
                out.names.insert(source[at + 2..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect());
            }
            for line in source.lines() {
                let line = line.trim_start();
                let line = line.strip_prefix("pub").map(|r| r.trim_start().strip_prefix('(').and_then(|r| r.split_once(')')).map_or(r, |(_, r)| r)).unwrap_or(line).trim_start();
                if let Some(rest) = line.strip_prefix("mod ") {
                    out.modules.insert(rest.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect());
                }
            }
            let known: HashSet<String> = self.facts.rust_files.values().filter_map(|root| rust_manifest_name(root)).collect();
            for (at, _) in source.match_indices("use ") {
                if source[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let Some(arg) = source[at + 4..].split(';').next().filter(|a| a.len() < 8000) else { continue };
                for (full, alias) in rust_use_paths(arg) {
                    let full = full.trim_start_matches("::").to_owned();
                    let all = out.paths.entry(alias.clone()).or_default();
                    if !all.contains(&full) {
                        all.push(full);
                    }
                    out.names.insert(alias);
                }
                if arg.contains('*') {
                    // (a glob of the standard library or of a crate outside the repository brings none of its types)
                    let head = arg.trim().trim_start_matches("::").split("::").next().unwrap_or("").trim().to_owned();
                    let foreign = matches!(head.as_str(), "std" | "core" | "alloc" | "proc_macro")
                        || !matches!(head.as_str(), "crate" | "self" | "super") && !known.contains(&head)
                            && !source.contains(&format!("mod {head}")) && head.starts_with(|c: char| c.is_ascii_lowercase());
                    out.glob |= !foreign;
                }
            }
            let out = std::rc::Rc::new(out);
            self.decl_files.borrow_mut().rust_names.insert(path.to_owned(), out.clone());
            out
        })
    }

    /// GO-02, GO-03: the function around the evaluated call declares a type or type parameter `name`: Some(constraint).
    pub(super) fn go_local_type(&self, name: &str) -> Option<Option<String>> {
        let known = self.memo.borrow().go_types.clone();
        let known = known.unwrap_or_else(|| {
            let mut out: Vec<(String, usize, usize, Option<String>)> = Vec::new();
            let source = String::from_utf8_lossy(self.src);
            // (most files declare types at package level only)
            if source.contains("func ") && (source.matches("type ").count() > source.lines().filter(|l| l.starts_with("type ")).count() || source.contains('[')) {
                if let Some(parsed) = parse(Family::Go, &self.ctx.path) {
                    for function in named_children(parsed.tree.root_node()).into_iter().filter(|n| matches!(n.kind(), "function_declaration" | "method_declaration")) {
                        let (from, to) = (function.start_byte(), function.end_byte());
                        // (the type arguments of the receiver are type parameters of the method)
                        if let Some(receiver) = function.child_by_field_name("receiver") {
                            let mut pending = vec![(receiver, false)];
                            while let Some((n, inside)) = pending.pop() {
                                if inside && n.kind() == "type_identifier" {
                                    out.push((text(n, &parsed.bytes).to_owned(), from, to, None));
                                }
                                pending.extend(named_children(n).into_iter().map(|c| (c, inside || n.kind() == "type_arguments")));
                            }
                        }
                        let mut pending = vec![function];
                        while let Some(n) = pending.pop() {
                            if matches!(n.kind(), "type_spec" | "type_alias" | "type_parameter_declaration") {
                                let mut cursor = n.walk();
                                let parameter = n.kind() == "type_parameter_declaration";
                                // (an alias names its target; the scope of a type is the rest of its block)
                                // (`#`: a type of the function, by its underlying type)
                                let constraint = n.child_by_field_name("type").filter(|_| n.child_by_field_name("type_parameters").is_none())
                                    .map(|t| format!("{}{}", if parameter { "" } else if n.kind() == "type_alias" { "=" } else { "#" }, text(t, &parsed.bytes)));
                                let (from, to) = if parameter { (from, to) } else { (n.start_byte(), {
                                    let mut block = n;
                                    while let Some(p) = block.parent() {
                                        block = p;
                                        if block.kind() == "block" {
                                            break;
                                        }
                                    }
                                    block.end_byte()
                                }) };
                                for name in n.children_by_field_name("name", &mut cursor) {
                                    out.push((text(name, &parsed.bytes).to_owned(), from, to, constraint.clone()));
                                }
                            }
                            pending.extend(named_children(n));
                        }
                    }
                }
            }
            let out = std::rc::Rc::new(out);
            self.memo.borrow_mut().go_types = Some(out.clone());
            out
        });
        // (the innermost declaration is the last one before the call)
        known.iter().filter(|(n, from, to, _)| n == name && *from <= self.byte && self.byte < *to).max_by_key(|(_, from, ..)| *from).map(|(.., constraint)| constraint.clone())
    }

    /// the type a Go alias names (`type Item = lib.Node`), written in the file `path` as `ty`.
    pub(super) fn go_alias(&self, ty: &Ty, path: &str) -> Option<(Ty, String)> {
        let directory = match ty.qualifier.split_once('.') {
            Some((package, _)) => self.facts.go_imports.get(path)?.get(package.trim())?.clone()?,
            None => parent_directory(path),
        };
        let (target, file) = self.facts.go_aliases.get(&(directory, ty.name.clone()))?;
        Some((parse_type(target)?, file.clone()))
    }

    /// The type an argument gives to the type parameter a generic Go function returns (`func Id[T any](x T) T`).
    pub(super) fn go_generic_result(&self, function: &MethodFact, call: Node, depth: usize) -> Option<Ty> {
        let result = parse_type(function.return_type.as_deref()?)?;
        let line = function.line?;
        let position = self.with_parsed(&function.path, |root, src| {
            let node = named_children(root).into_iter().find(|n| n.kind() == "function_declaration" && n.start_position().row + 1 == line)?;
            let named = |list: Option<Node>, kind: &str| -> Vec<(String, String)> {
                let mut out = Vec::new();
                for p in list.map(named_children).unwrap_or_default().into_iter().filter(|p| p.kind() == kind) {
                    let written = p.child_by_field_name("type").map(|t| text(t, src).trim().to_owned()).unwrap_or_default();
                    let mut cursor = p.walk();
                    out.extend(p.children_by_field_name("name", &mut cursor).map(|n| (text(n, src).to_owned(), written.clone())));
                }
                out
            };
            let own = named(node.child_by_field_name("type_parameters"), "type_parameter_declaration");
            own.iter().find(|(n, _)| *n == result.name && result.qualifier == result.name && result.args.is_empty())?;
            named(node.child_by_field_name("parameters"), "parameter_declaration").iter().position(|(_, t)| t.trim_start_matches('*') == result.name)
        })?;
        // (the pointer of `*T` is not part of a type here)
        self.type_of(call_arguments(call)?.into_iter().nth(position)?, depth + 1)
    }
}

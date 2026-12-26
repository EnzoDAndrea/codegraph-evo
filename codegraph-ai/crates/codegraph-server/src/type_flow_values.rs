// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a repository function or method used as a value and not
//! called there (`xs.map(helper)`, `T::f`, `&C::m`, `pkg.F`, an argument, an assignment, a returned value) is a
//! `References` edge from the function that writes it, never a `Calls` edge. C, C++, Rust and Go: the name is looked up
//! as the call of the same name would be; a name a local hides, or one with more than one function, gives nothing.
use super::*;

const RESOLVER: &str = "function_value_v1";

fn handled(f: Family) -> bool {
    matches!(f, Family::Rust | Family::Go | Family::Cpp)
}

/// Whether the node stands where a value is given: an argument, an initializer, an assigned or returned value.
fn value_position(f: Family, node: Node, src: &[u8]) -> bool {
    let Some(parent) = node.parent() else { return false };
    let is = |field: &str| parent.child_by_field_name(field).is_some_and(|n| n.id() == node.id());
    match (f, parent.kind()) {
        (Family::Cpp, "pointer_expression") => text(parent, src).starts_with('&') && value_position(f, parent, src),
        (Family::Rust, "reference_expression") => value_position(f, parent, src),
        (_, "argument_list" | "arguments" | "initializer_list" | "array_expression" | "literal_element" | "return_statement" | "return_expression") => true,
        (_, "init_declarator" | "let_declaration" | "field_initializer" | "initializer_pair") => is("value"),
        (Family::Cpp | Family::Rust, "assignment_expression") => is("right"),
        (Family::Go, "expression_list") => parent.parent().is_some_and(|p| match p.kind() {
            "assignment_statement" | "short_var_declaration" => p.child_by_field_name("right").is_some_and(|r| r.id() == parent.id()),
            "var_spec" => p.child_by_field_name("value").is_some_and(|r| r.id() == parent.id()),
            "return_statement" => true,
            _ => false,
        }),
        _ => false,
    }
}

fn candidate(f: Family, kind: &str) -> bool {
    match f {
        Family::Rust => matches!(kind, "identifier" | "scoped_identifier"),
        Family::Go => matches!(kind, "identifier" | "selector_expression"),
        Family::Cpp => matches!(kind, "identifier" | "qualified_identifier"),
        _ => false,
    }
}

impl Eval<'_> {
    /// The one function or method the value `node` names.
    fn function_value(&self, node: Node) -> Option<NodeId> {
        let written = text(node, self.src);
        match self.ctx.family {
            Family::Go => {
                if node.kind() == "selector_expression" {
                    let (object, name) = (node.child_by_field_name("operand")?, text(node.child_by_field_name("field")?, self.src));
                    if let Some(directory) = self.go_package(object) {
                        return self.go_function(&directory?, name);
                    }
                    let ty = self.type_of(object, 0).filter(|t| t.wraps.is_empty() && !structural(t))?;
                    return self.lookup(&self.resolve_type(&ty)?, name, None, false).map(|m| m.id);
                }
                if !matches!(self.find_decl(written, node), Lookup::Missing) {
                    return None;
                }
                self.go_function(&parent_directory(&self.ctx.path), written)
            }
            Family::Rust => match written.rsplit_once("::") {
                None => {
                    if let Some(item) = self.rust_block_item(written, node) {
                        return Some(item.id);
                    }
                    if !matches!(self.find_decl(written, node), Lookup::Missing) {
                        return None;
                    }
                    if let Some(id) = self.rust_path_function(written) {
                        return Some(id);
                    }
                    let here: Vec<&MethodFact> = self.facts.functions.get(&(Family::Rust, written.to_owned())).into_iter().flatten()
                        .filter(|m| m.path == self.ctx.path && !m.is_signature).collect();
                    match here[..] {
                        [one] => return Some(one.id),
                        [] => {}
                        _ => return None,
                    }
                    let mut imported: Vec<String> = Vec::new();
                    let mut n = node;
                    while let Some(parent) = n.parent() {
                        for item in named_children(parent).into_iter().filter(|c| c.kind() == "use_declaration") {
                            let Some(argument) = item.child_by_field_name("argument") else { continue };
                            imported.extend(rust_use_paths(text(argument, self.src)).into_iter().filter(|(_, alias)| alias == written).map(|(path, _)| path));
                        }
                        n = parent;
                    }
                    imported.sort();
                    imported.dedup();
                    let [path] = &imported[..] else { return None };
                    let (qualifier, name) = path.rsplit_once("::")?;
                    self.rust_function_value(qualifier, name, node)
                }
                Some((qualifier, name)) => {
                    let last = qualifier.rsplit("::").next()?.trim();
                    if qualifier.contains('<') {
                        return None;
                    }
                    if last == "Self" || last.starts_with(|c: char| c.is_ascii_uppercase()) {
                        let t = self.rust_path_owner(qualifier)?;
                        // a variant (`E::V`) is no method: the lookup finds none
                        return if t.is_interface { None } else { self.lookup(&t, name.trim(), None, true).map(|m| m.id) };
                    }
                    if !matches!(self.find_decl(qualifier.split("::").next()?.trim(), node), Lookup::Missing) {
                        return None;
                    }
                    self.rust_function_value(qualifier, name.trim(), node)
                }
            },
            Family::Cpp => {
                let flat: String = written.split_whitespace().collect();
                if flat.contains('<') {
                    return None;
                }
                let (qualifier, name) = match flat.rsplit_once("::") {
                    Some((q, n)) => (Some(q), n),
                    None => (None, flat.as_str()),
                };
                match qualifier {
                    None => {
                        if !matches!(self.find_decl(name, node), Lookup::Missing) {
                            return None;
                        }
                        // a member of the class around hides the functions of its namespaces
                        if let Some(t) = self.owner_ty().and_then(|o| self.resolve_type(&o)) {
                            if self.field_type(&t, name, 0).is_some() || self.class_fields(&t).iter().any(|(n, _, _)| n == name)
                                || self.facts.methods.get(&(Family::Cpp, t.name.clone())).is_some_and(|all| all.iter().any(|m| m.name == name)) {
                                return None;
                            }
                        }
                    }
                    Some(q) if !q.is_empty() => {
                        if let Some(t) = parse_type(q).and_then(|t| self.resolved(t)).and_then(|t| self.resolve_type(&t)) {
                            return self.lookup(&t, name, None, false).map(|m| m.id);
                        }
                    }
                    _ => {}
                }
                // C: no overloads; the file's own function, else the one with external linkage
                let all = self.facts.functions.get(&(Family::Cpp, name.to_owned()))?;
                if self.ctx.path.ends_with(".c") {
                    let own: Vec<&MethodFact> = all.iter().filter(|m| !m.is_signature && m.path == self.ctx.path).collect();
                    let found = if own.is_empty() { all.iter().filter(|m| !m.is_signature && !m.internal && m.path.ends_with(".c")).collect() } else { own };
                    let [one] = found[..] else { return None };
                    return Some(one.id);
                }
                let mut arities: Vec<usize> = self.facts.functions.get(&(Family::Cpp, name.to_owned()))?.iter().map(|m| m.arity.unwrap_or(0)).collect();
                arities.sort_unstable();
                arities.dedup();
                let mut found: Vec<NodeId> = Vec::new();
                for arity in arities {
                    let all = self.facts.functions.get(&(Family::Cpp, name.to_owned()))?;
                    // an overload set has no single function without the type it is converted to
                    if all.iter().filter(|m| !m.is_signature && m.arity.unwrap_or(0) == arity && !(m.internal && m.path != self.ctx.path)).count() > 1 {
                        return None;
                    }
                    found.extend(self.cpp_free_function_in(qualifier, name, arity, node).map(|m| m.id));
                }
                found.sort_unstable();
                found.dedup();
                let [one] = found[..] else { return None };
                Some(one)
            }
            _ => None,
        }
    }

    fn go_function(&self, directory: &str, name: &str) -> Option<NodeId> {
        let own = parent_directory(&self.ctx.path) == directory;
        let found: Vec<&MethodFact> = self.facts.functions.get(&(Family::Go, name.to_owned()))?.iter()
            .filter(|m| if own { self.facts.go_visible(&m.path, &self.ctx.path) } else { parent_directory(&m.path) == directory && !m.path.ends_with("_test.go") }).collect();
        let [one] = found[..] else { return None };
        Some(one.id)
    }

    fn rust_function_value(&self, qualifier: &str, name: &str, at: Node) -> Option<NodeId> {
        let mut arities: Vec<usize> = self.facts.functions.get(&(Family::Rust, name.to_owned()))?.iter().map(|m| m.arity.unwrap_or(0)).collect();
        arities.sort_unstable();
        arities.dedup();
        let mut found: Vec<NodeId> = arities.into_iter().filter_map(|arity| match self.rust_module_function(qualifier, name, arity, at) {
            Some(Decision::Edge(id, _)) => Some(id),
            _ => None,
        }).collect();
        found.sort_unstable();
        found.dedup();
        let [one] = found[..] else { return None };
        Some(one)
    }
}

/// Rebuilds the edges of the callers whose language `within` accepts.
pub(super) fn resolve(graph: &mut CodeGraph, facts: &Facts, within: &dyn Fn(&str) -> bool) {
    let stale: Vec<codegraph::EdgeId> = graph.iter_edges()
        .filter(|(_, e)| e.edge_type == EdgeType::References && e.properties.get_string("resolver") == Some(RESOLVER))
        .filter(|(_, e)| graph.get_node(e.source_id).ok().and_then(|n| n.properties.get_string("language")).is_none_or(within))
        .map(|(id, _)| id).collect();
    for id in stale {
        let _ = graph.delete_edge(id);
    }
    // the functions of each file: (first line, last line, node)
    let mut files: HashMap<(Family, String), Vec<(usize, usize, NodeId)>> = HashMap::new();
    for (id, node) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Function) {
        let p = &node.properties;
        let Some(f) = p.get_string("language").filter(|l| within(l)).and_then(family).filter(|f| handled(*f)) else { continue };
        let (Some(path), Some(start), Some(end)) = (p.get_string("path"), p.get_int("line_start"), p.get_int("line_end")) else { continue };
        if p.get_bool("is_signature") != Some(true) {
            files.entry((f, path.to_owned())).or_default().push((start.max(0) as usize, end.max(0) as usize, id));
        }
    }
    // the names that can be a function: everything else is skipped before any lookup
    let names: HashSet<(Family, &str)> = facts.functions.keys().map(|(f, n)| (*f, n.as_str()))
        .chain(facts.methods.iter().flat_map(|((f, _), all)| all.iter().map(|m| (*f, m.name.as_str())))).collect();
    let cache = std::cell::RefCell::new(DeclCache::default());
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|a, b| a.0 .1.cmp(&b.0 .1));
    let mut edges: Vec<(NodeId, NodeId, PropertyMap)> = Vec::new();
    for ((f, path), functions) in files {
        if crate::index_operation::quiesce_pending() {
            break;
        }
        TYPES_OF.set(Some(f));
        let Some(source) = parse(f, &path) else { continue };
        let memo = std::cell::RefCell::new(FileMemo::default());
        // the names a Rust `use … as helper` gives
        let written = if f == Family::Rust { std::str::from_utf8(&source.bytes).unwrap_or("") } else { "" };
        let renamed: HashSet<&str> = written.split(" as ").skip(1)
            .filter_map(|rest| rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next()).collect();
        let mut pending = vec![source.tree.root_node()];
        while let Some(node) = pending.pop() {
            if !candidate(f, node.kind()) || !value_position(f, node, &source.bytes) {
                pending.extend(named_children(node));
                continue;
            }
            let last = last_identifier(text(node, &source.bytes));
            if !names.contains(&(f, last)) && !renamed.contains(last) {
                pending.extend(named_children(node));
                continue;
            }
            let line = node.start_position().row + 1;
            let mut around: Vec<&(usize, usize, NodeId)> = functions.iter().filter(|(s, e, _)| *s <= line && line <= *e).collect();
            let least = around.iter().map(|(s, e, _)| e - s).min().unwrap_or(0);
            around.retain(|(s, e, _)| e - s == least);
            // several functions of one line: the one whose text holds the value, by its bytes or by its name
            if around.len() > 1 {
                let int = |id: NodeId, key: &str| graph.get_node(id).ok().and_then(|n| n.properties.get_int(key)).map(|v| v as usize);
                let inside: Vec<&(usize, usize, NodeId)> = around.iter().copied().filter(|(_, _, id)| int(*id, "declaration_start_byte").is_some_and(|b| b <= node.start_byte())
                    && int(*id, "declaration_end_byte").is_some_and(|b| node.end_byte() <= b)).collect();
                if !inside.is_empty() {
                    around = inside;
                } else {
                    let mut up = node.parent();
                    while let Some(n) = up {
                        let name = n.child_by_field_name("name").map(|x| text(x, &source.bytes)).filter(|_| syntax(f).functions.contains(&n.kind()));
                        if let Some(name) = name {
                            around.retain(|(_, _, id)| graph.get_node(*id).ok().and_then(|n| n.properties.get_string("name")).is_some_and(|x| x.rsplit(['.', ':']).next() == Some(name)));
                            break;
                        }
                        up = n.parent();
                    }
                }
                around.sort_by_key(|(_, _, id)| (int(*id, "declaration_start_byte"), *id));
            }
            let Some(&&(_, _, owner)) = around.first() else { continue };
            let Ok(caller) = graph.get_node(owner) else { continue };
            let eval = Eval {
                facts,
                syntax: syntax(f),
                ctx: Ctx { family: f, path: path.clone(), crate_root: caller.properties.get_string("rust_crate_root").unwrap_or("").to_owned() },
                src: &source.bytes,
                decl_files: &cache,
                owner: function_owner(f, node, &source.bytes).filter(|_| f == Family::Cpp).or_else(|| owner_of(caller)).or_else(|| function_owner(f, node, &source.bytes)),
                owner_scope: (f == Family::Cpp).then(|| caller_scope(caller)).flatten(),
                scope: rust_scope(caller),
                line,
                byte: node.start_byte(),
                active: std::cell::Cell::new(0),
                memo: &memo,
            };
            if let Some(target) = eval.function_value(node) {
                edges.push((owner, target, PropertyMap::new().with("reference_kind", "function_value").with("resolver", RESOLVER)
                    .with("resolution_status", "resolved_static").with("resolver_evidence_version", 1i64)
                    .with("line", line as i64).with("column", node.start_position().column as i64)));
            }
        }
    }
    TYPES_OF.set(None);
    for (from, to, props) in edges {
        let _ = graph.add_edge(from, to, EdgeType::References, props);
    }
}

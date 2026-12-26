// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the facts read from the graph once per run of the common type-flow pass.
use super::*;

impl Facts {
    /// A free Rust function by its node.
    pub(super) fn rust_function(&self, id: NodeId) -> Option<&MethodFact> {
        self.functions.get(&(Family::Rust, self.rust_function_names.get(&id)?.clone()))?.iter().find(|m| m.id == id)
    }

    /// Whether a function, a method, a type or an alias of the repository has the last name of the free call `callee`;
    /// true for any call through a value or a template.
    pub(super) fn cpp_knows(&self, callee: &str) -> bool {
        if callee.is_empty() || callee.contains(['.', '>', '<', '(', '[']) {
            return true;
        }
        let name = callee.rsplit("::").next().unwrap_or(callee).trim();
        let key = (Family::Cpp, name.to_owned());
        self.functions.contains_key(&key) || self.types.contains_key(&key) || self.cpp_aliases.contains_key(name) || self.cpp_methods.contains(name)
    }

    /// what decides whether a C++ name is visible: the namespaces each file writes in, the namespaces and
    /// names its usings bring, its function-like macros, the class templates and the bases outside the repository.
    fn cpp_names(&mut self, id: NodeId, node: &GraphNode) {
        let p = &node.properties;
        let Some(path) = p.get_string("path") else { return };
        let list = |key: &str| p.get_string_list_compat(key).unwrap_or_default();
        for entry in list("cpp_using_directives").iter().chain(&list("cpp_using_declarations")) {
            let mut parts = entry.splitn(3, '|');
            if let (Some(scope), Some(written)) = (parts.next(), parts.next()) {
                self.cpp_usings.entry(path.to_owned()).or_default().insert((scope.to_owned(), cpp_scope(written)));
            }
        }
        if node.node_type == NodeType::Function {
            let names = list("cpp_template_types");
            if !names.is_empty() {
                self.cpp_function_parameters.insert(id, names);
            }
        }
        if p.get_string("macro_kind") == Some("function") {
            // (the function of the other branch is the one called)
            if let Some(name) = p.get_string("name").filter(|_| p.get_bool("cpp_beside_function") != Some(true)) {
                self.cpp_macros.entry(name.to_owned()).or_default().push((path.to_owned(), p.get_int("line_start").unwrap_or(0).max(0) as usize));
            }
            return;
        }
        if node.node_type == NodeType::Class {
            self.cpp_member_names.insert(id, list("cpp_member_names"));
            if p.contains_key("cpp_template_names") {
                self.cpp_templates.insert(id);
            }
            let foreign: Vec<String> = list("cpp_unresolved_bases");
            if !foreign.is_empty() {
                self.cpp_foreign_bases.insert(id, foreign);
            }
            let usings: Vec<String> = list("cpp_member_usings");
            if !usings.is_empty() {
                self.cpp_member_usings.insert(id, usings);
            }
            // (not a class nested in one: `SkipList<Key>::Node`)
            if let Some((head, args)) = p.get_string("name").filter(|n| n.trim_end().ends_with('>')).and_then(|n| n.split_once('<')) {
                let args = args.rsplit_once('>').map_or(args, |(a, _)| a).to_owned();
                self.cpp_specialized.entry(head.trim().rsplit("::").next().unwrap_or("").to_owned()).or_default().push((id, (args, list("cpp_template_names"))));
            }
        }
        if let Some((scope, _)) = p.get_string("qualified_name").or_else(|| p.get_string("name")).map(cpp_scope).as_deref().and_then(|q| q.rsplit_once("::")) {
            let scopes = self.cpp_file_scopes.entry(path.to_owned()).or_default();
            if !scopes.contains(scope) {
                scopes.insert(scope.to_owned());
            }
        }
    }

    pub(crate) fn build(graph: &CodeGraph) -> Self {
        let rust = graph.iter_nodes().any(|(_, n)| n.node_type == NodeType::CodeFile && n.properties.get_string("language") == Some("rust"));
        let mut facts = Facts {
            go_imports: crate::watcher::go_bindings::package_imports(graph),
            go_builds: crate::watcher::go_bindings::Builds::new(graph),
            rust_paths: rust.then(|| crate::watcher::rust_bindings::RustPaths::new(graph)),
            ..Facts::default()
        };
        // owners known only through `Contains` (TypeScript class members)
        let mut contained: HashMap<NodeId, String> = HashMap::new();
        for (_, edge) in graph.iter_edges() {
            if edge.edge_type != EdgeType::Contains {
                continue;
            }
            let (Ok(parent), Ok(child)) = (graph.get_node(edge.source_id), graph.get_node(edge.target_id)) else { continue };
            if child.node_type == NodeType::EnumVariant {
                if let Some(name) = child.properties.get_string("name") {
                    facts.enum_variants.entry((edge.source_id, name.to_owned())).or_default().push(edge.target_id);
                }
                continue;
            }
            if matches!(parent.node_type, NodeType::Class | NodeType::Interface) && child.node_type == NodeType::Function {
                if let Some(name) = parent.properties.get_string("name") {
                    contained.insert(edge.target_id, name.rsplit(['.', ':']).next().unwrap_or(name).to_owned());
                }
            }
        }
        let mut go_aliases: Vec<(i64, String, String, String)> = Vec::new();
        for (id, node) in graph.iter_nodes() {
            if node.node_type == NodeType::Module && node.properties.get_string("owner_path").is_some() {
                if let Some(name) = node.properties.get_string("name") {
                    facts.cpp_included.insert(name.rsplit('/').next().unwrap_or(name).to_owned());
                }
            }
            if let (Some(path), Some(root)) = (node.properties.get_string("path"), node.properties.get_string("rust_crate_root")) {
                if !facts.rust_files.contains_key(path) {
                    facts.rust_files.insert(path.to_owned(), root.to_owned());
                }
            }
            let family = family_of_node(node);
            TYPES_OF.set(family);
            if let (Some(Family::Go), NodeType::CodeFile, Some(path), Some(package)) =
                (family, &node.node_type, node.properties.get_string("path"), node.properties.get_string("go_package")) {
                facts.go_packages.insert(path.to_owned(), package.to_owned());
            }
            // (a C++ class node carries no language)
            if family == Some(Family::Cpp) {
                facts.cpp_names(id, node);
            }
            if node.properties.get_string("rust_kind") == Some("macro_rules") {
                if let Some(name) = node.properties.get_string("name") {
                    facts.rust_macros.insert(name.trim_end_matches('!').to_owned());
                }
                continue;
            }
            if let (Some(target), Some(path)) = (node.properties.get_string("rust_alias_target"), node.properties.get_string("path")) {
                let parameters = node.properties.get_string("type_parameters").unwrap_or("").split(',').filter(|p| !p.is_empty()).map(str::to_owned).collect();
                facts.rust_aliases.insert(id, RustAlias { target: target.to_owned(), parameters,
                    at: place(path, node.properties.get_string("rust_crate_root").unwrap_or(""), node.properties.get_string("lexical_scope").unwrap_or("")) });
                continue;
            }
            // `statics` reads the declarations of Java, C# and Kotlin from their sources
            if matches!(family, Some(Family::Java | Family::CSharp | Family::Kotlin)) {
                continue;
            }
            match node.node_type {
                NodeType::Class | NodeType::Interface => {
                    let Some(f) = family else { continue };
                    if f == Family::Go && node.node_type == NodeType::Interface {
                        let embedded: Vec<String> = node.properties.get_string("go_interface_embedded").and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
                        if !embedded.is_empty() {
                            facts.go_embedded.insert(id, embedded);
                        }
                    }
                    // C/C++ forward declarations (`class Env;`) are not types to look members up in: only the
                    // definition carries the member table
                    if f == Family::Cpp && node.properties.get_string("cpp_member_lookup").is_none() {
                        if node.properties.get_string_list_compat("attributes").is_some_and(|all| all.iter().any(|a| a == "enum")) {
                            if let Some(name) = node.properties.get_string("name") {
                                let (scope, simple) = name.rsplit_once("::").unwrap_or(("", name));
                                facts.cpp_enums.entry(simple.to_owned()).or_default().insert(cpp_scope(scope));
                            }
                        }
                        continue;
                    }
                    let Some(name) = node.properties.get_string("name") else { continue };
                    let simple = name.rsplit("::").next().unwrap_or(name).rsplit('.').next().unwrap_or(name).to_owned();
                    if simple.is_empty() {
                        continue;
                    }
                    // CPP-08: a specialization `ns::Box<ns::Item>` is known by its arguments, its members by `Box`
                    let (simple, own) = match name.split_once('<').filter(|_| f == Family::Cpp && name.trim_end().ends_with('>')) {
                        Some((head, args)) => {
                            let head = head.trim().rsplit("::").next().unwrap_or(head).to_owned();
                            (format!("{head}<{args}"), head)
                        }
                        None => (simple.clone(), simple),
                    };
                    facts.type_of_id.insert(id, (f, simple.clone()));
                    facts.types.entry((f, simple)).or_default().push(TypeFact {
                        id,
                        name: own,
                        qualified: node.properties.get_string("qualified_name").unwrap_or(name).to_owned(),
                        path: node.properties.get_string("path").unwrap_or("").to_owned(),
                        crate_root: node.properties.get_string("rust_crate_root").unwrap_or("").to_owned(),
                        line_start: node.properties.get_int("line_start").unwrap_or(0).max(0) as usize,
                        line_end: node.properties.get_int("line_end").unwrap_or(0).max(0) as usize,
                        is_interface: node.node_type == NodeType::Interface,
                        module: if f == Family::Rust { node.properties.get_string("lexical_scope").unwrap_or("").to_owned() } else { String::new() },
                        enclosing: None,
                    });
                }
                NodeType::Type => {
                    // a Go defined type (`type ShellCompDirective int`, `type byName []*Command`)
                    // is a type with methods; its underlying type is read for indexing and ranging
                    if family == Some(Family::Go) && node.properties.get_string("go_declaration_kind") == Some("defined_type") {
                        let (Some(name), Some(path)) = (node.properties.get_string("name"), node.properties.get_string("path")) else { continue };
                        if let Some(underlying) = node.properties.get_string("signature").and_then(|s| s.trim().strip_prefix(name)).map(str::trim).filter(|u| !u.is_empty()) {
                            facts.go_underlying.insert(id, (underlying.to_owned(), path.to_owned()));
                        }
                        facts.type_of_id.insert(id, (Family::Go, name.to_owned()));
                        facts.types.entry((Family::Go, name.to_owned())).or_default().push(TypeFact {
                            id,
                            name: name.to_owned(),
                            qualified: node.properties.get_string("qualified_name").unwrap_or(name).to_owned(),
                            path: path.to_owned(),
                            crate_root: String::new(),
                            line_start: node.properties.get_int("line_start").unwrap_or(0).max(0) as usize,
                            line_end: node.properties.get_int("line_end").unwrap_or(0).max(0) as usize,
                            is_interface: false,
                            module: String::new(),
                            enclosing: None,
                        });
                        continue;
                    }
                    if family == Some(Family::Go) {
                        let (Some(name), Some(path), Some(signature)) = (node.properties.get_string("name"), node.properties.get_string("path"), node.properties.get_string("signature")) else { continue };
                        let signature = signature.trim().trim_start_matches("type ").trim();
                        let line = node.properties.get_int("line_start").unwrap_or(0);
                        if let Some(target) = signature.strip_prefix(name).map(str::trim).and_then(|r| r.strip_prefix('=')) {
                            go_aliases.push((line, name.to_owned(), target.trim().to_owned(), path.to_owned()));
                        }
                        continue;
                    }
                    if family != Some(Family::Cpp) {
                        continue;
                    }
                    let (Some(name), Some(signature)) = (node.properties.get_string("name"), node.properties.get_string("signature")) else { continue };
                    let simple = name.rsplit("::").next().unwrap_or(name).to_owned();
                    if let Some(target) = cpp_alias_target(signature, &simple) {
                        let enclosing = node.properties.get_string("parent_class").map(|p| p.rsplit("::").next().unwrap_or(p).to_owned());
                        let path = node.properties.get_string("path").unwrap_or("").to_owned();
                        facts.cpp_alias_nodes.entry(simple.clone()).or_default().push((enclosing.clone(), target.clone(), path.clone(), id));
                        facts.cpp_aliases.entry(simple).or_default().push((enclosing, target, path));
                    }
                }
                NodeType::Function => {
                    let Some(f) = family else { continue };
                    let Some(name) = node.properties.get_string("name") else { continue };
                    if f == Family::Cpp && crate::watcher::cpp_bindings::macro_functions::declares_copy(&node.properties) {
                        continue;
                    }
                    let simple = name.rsplit("::").next().unwrap_or(name).rsplit('.').next().unwrap_or(name).to_owned();
                    let signature = node.properties.get_string("signature").unwrap_or("");
                    let fact = MethodFact {
                        id,
                        name: simple.clone(),
                        path: node.properties.get_string("path").unwrap_or("").to_owned(),
                        crate_root: node.properties.get_string("rust_crate_root").unwrap_or("").to_owned(),
                        arity: cpp_arity(f, node).or_else(|| arity_of(node)),
                        return_type: node.properties.get_string("return_type").map(str::to_owned)
                            .or_else(|| return_from_signature(f, signature))
                            .map(|t| if f == Family::Go { go_rules::one_result(t) } else { t }),
                        // C/C++ member declarations in a class body carry no `is_signature`: their scope says so
                        is_signature: node.properties.get_bool("is_signature") == Some(true)
                            || (f == Family::Cpp && matches!(node.properties.get_string("source_scope_kind"), Some("field_declaration" | "declaration"))),
                        is_virtual: signature.contains("virtual") || signature.replace(' ', "").contains("=0;")
                            || node.properties.get_bool("is_abstract") == Some(true),
                        module: rust_scope(node),
                        is_deleted: node.properties.get_string("cpp_special_definition") == Some("delete"),
                        line: node.properties.get_int("line_start").and_then(|l| usize::try_from(l).ok()),
                        scope: (f == Family::Cpp).then(|| node.properties.get_string("qualified_name")).flatten()
                            .and_then(|q| q.strip_suffix(simple.as_str()).map(|p| cpp_scope(p.trim_end_matches(':'))))
                            .filter(|s| !s.is_empty()),
                        param_types: param_types_of(f, node),
                        defaults: node.properties.get_int("cpp_default_arguments").unwrap_or(0).max(0) as usize,
                        internal: node.properties.get_bool("cpp_internal_linkage") == Some(true),
                        rust_trait_impl: node.properties.get_string("rust_impl_trait").is_some(),
                        rust_header: (f == Family::Rust).then(|| rust_header(signature, &simple)).flatten(),
                    };
                    // a free function declaration carries no parameter facts: its written
                    // header gives the parameter types and the default arguments
                    let mut fact = fact;
                    if f == Family::Cpp && fact.is_signature && fact.param_types.is_none() {
                        if let Some((types, defaults)) = cpp_declared_params(signature, &simple) {
                            fact.arity = Some(types.len());
                            fact.defaults = defaults;
                            fact.param_types = Some(types);
                        } else if signature.contains('=') {
                            // an unread header with default arguments: any shorter call may be this one
                            fact.defaults = fact.arity.unwrap_or(0);
                        }
                    }
                    if let (Some(owner), Some(tr)) = (owner_of(node), node.properties.get_string("rust_impl_trait")) {
                        if let Some(tr) = parse_type(tr) {
                            let (path, root) = fact.place();
                            facts.rust_impls.entry(owner).or_default().insert((tr, path, root));
                        }
                    }
                    if f == Family::Rust {
                        if let Some(owner) = owner_of(node) {
                            facts.rust_by_name.entry(simple.clone()).or_default()
                                .push((owner, node.properties.get_string("rust_impl_trait").is_some(), fact.clone()));
                        }
                    }
                    match owner_of(node).or_else(|| contained.get(&id).cloned()) {
                        Some(owner) => facts.methods.entry((f, owner)).or_default().push(fact),
                        None => {
                            if f == Family::Rust {
                                facts.rust_function_names.insert(id, simple.clone());
                            }
                            facts.functions.entry((f, simple)).or_default().push(fact);
                        }
                    }
                }
                NodeType::Variable if node.properties.get_bool("is_field") == Some(true) => {
                    let Some(f) = family else { continue };
                    let (Some(name), Some(owner), Some(ty)) = (
                        node.properties.get_string("name"),
                        node.properties.get_string("parent_class").and_then(|o| o.rsplit("::").next()),
                        node.properties.get_string("type_annotation"),
                    ) else {
                        continue;
                    };
                    facts.graph_fields.entry((f, owner.to_owned(), name.to_owned())).or_default().push(ty.to_owned());
                }
                _ => {}
            }
        }
        TYPES_OF.set(None);
        for (_, edge) in graph.iter_edges() {
            if matches!(edge.edge_type, EdgeType::Extends | EdgeType::Implements)
                && facts.type_of_id.contains_key(&edge.source_id)
                && facts.type_of_id.contains_key(&edge.target_id)
                && edge.source_id != edge.target_id
            {
                facts.supers.entry(edge.source_id).or_default().push(edge.target_id);
            } else if edge.edge_type == EdgeType::Extends && facts.type_of_id.get(&edge.source_id).is_some_and(|(f, _)| *f == Family::Cpp) {
                // CPP-08: a base template without a body of its own (`template <class F> class Mock;`) is its one specialization
                let Some(name) = graph.get_node(edge.target_id).ok().and_then(|n| n.properties.get_string("name")).map(cpp_scope) else { continue };
                let all: Vec<NodeId> = facts.cpp_specialized.get(name.rsplit("::").next().unwrap_or(&name)).into_iter().flatten()
                    .filter(|(id, _)| graph.get_node(*id).ok().and_then(|n| n.properties.get_string("name")).map(cpp_scope).as_deref() == Some(name.as_str()))
                    .map(|(id, _)| *id).collect();
                match all[..] {
                    [one] if one != edge.source_id => facts.supers.entry(edge.source_id).or_default().push(one),
                    _ => facts.cpp_foreign_bases.entry(edge.source_id).or_default().push(name),
                }
            }
        }
        // C++ nested classes: the qualified prefix is itself a class
        let classes: HashSet<String> = facts.types.iter().filter(|((f, _), _)| *f == Family::Cpp)
            .flat_map(|(_, list)| list.iter().map(|t| t.qualified.clone())).collect();
        for ((f, _), list) in facts.types.iter_mut() {
            if *f != Family::Cpp {
                continue;
            }
            for t in list.iter_mut() {
                if let Some((prefix, _)) = t.qualified.rsplit_once("::") {
                    if classes.contains(prefix) {
                        t.enclosing = prefix.rsplit("::").next().map(str::to_owned);
                    }
                }
            }
        }
        // default arguments are written on the declaration; the out-of-line definition of the
        // same name, owner, scope and parameter types takes them
        for list in facts.methods.iter_mut().filter(|((f, _), _)| *f == Family::Cpp).map(|(_, l)| l)
            .chain(facts.functions.iter_mut().filter(|((f, _), _)| *f == Family::Cpp).map(|(_, l)| l)) {
            let declared: Vec<(String, Option<String>, Vec<String>, usize)> = list.iter()
                .filter(|m| m.is_signature && m.defaults > 0)
                .filter_map(|m| Some((m.name.clone(), m.scope.clone(), cpp_signature_key(m.param_types.as_ref()?), m.defaults)))
                .collect();
            if declared.is_empty() {
                continue;
            }
            for m in list.iter_mut().filter(|m| !m.is_signature) {
                let Some(key) = m.param_types.as_ref().map(|p| cpp_signature_key(p)) else { continue };
                if let Some(d) = declared.iter().filter(|(n, sc, k, _)| *n == m.name && (sc.is_none() || m.scope.is_none() || *sc == m.scope) && *k == key)
                    .map(|(_, _, _, d)| *d).max() {
                    m.defaults = m.defaults.max(d);
                }
            }
        }
        // R2-GO-01: a type or alias declared in a function is not the package's (read from the source at the call)
        let mut spans: HashMap<&str, Vec<(i64, i64)>> = HashMap::new();
        for (_, n) in graph.iter_nodes().filter(|(_, n)| n.node_type == NodeType::Function && n.properties.get_string("language") == Some("go")
            && n.properties.get_string("go_declaration_kind").is_none() && n.properties.get_bool("is_synthetic") != Some(true)) {
            if let (Some(path), Some(from), Some(to)) = (n.properties.get_string("path"), n.properties.get_int("line_start"), n.properties.get_int("line_end")) {
                spans.entry(path).or_default().push((from, to));
            }
        }
        let local = |path: &str, from: i64, to: i64| spans.get(path).is_some_and(|all| all.iter().any(|(s, e)| *s <= from && to <= *e));
        for ((f, _), all) in facts.types.iter_mut() {
            if *f == Family::Go {
                all.retain(|t| !local(&t.path, t.line_start as i64, t.line_end as i64));
            }
        }
        facts.types.retain(|(f, _), all| *f != Family::Go || !all.is_empty());
        for (line, name, target, path) in go_aliases {
            if !local(&path, line, line) {
                facts.go_aliases.insert((parent_directory(&path), name), (target, path));
            }
        }
        for ((f, name), all) in &facts.functions {
            if *f == Family::Cpp && all.iter().any(|m| m.scope != all[0].scope) {
                facts.cpp_shared.insert(name.clone());
            }
        }
        facts.cpp_shared.extend(facts.types.keys().filter(|(f, _)| *f == Family::Cpp).map(|(_, n)| n.clone())
            .chain(facts.cpp_aliases.keys().cloned())
            .chain(facts.cpp_macros.keys().cloned())
            .chain(facts.graph_fields.keys().filter(|(f, ..)| *f == Family::Cpp).map(|(_, _, n)| n.clone())));
        facts.cpp_methods = facts.methods.iter().filter(|((f, _), _)| *f == Family::Cpp).flat_map(|(_, all)| all.iter().map(|m| m.name.clone())).collect();
        // the nodes of a graph come in no order: what is taken first must not depend on it
        for all in facts.types.values_mut() {
            all.sort_by_key(|t| t.id);
        }
        for all in facts.methods.values_mut().chain(facts.functions.values_mut()) {
            all.sort_by_key(|m| m.id);
        }
        for all in facts.rust_by_name.values_mut() {
            all.sort_by_key(|(_, _, m)| m.id);
        }
        for all in facts.supers.values_mut().chain(facts.enum_variants.values_mut()) {
            all.sort_unstable();
        }
        for all in facts.cpp_aliases.values_mut() {
            all.sort();
        }
        for all in facts.cpp_alias_nodes.values_mut() {
            all.sort();
        }
        for all in facts.cpp_specialized.values_mut() {
            all.sort();
        }
        for all in facts.cpp_macros.values_mut().map(|v| v as &mut Vec<_>) {
            all.sort();
        }
        for all in facts.graph_fields.values_mut() {
            all.sort();
        }
        facts
    }
}

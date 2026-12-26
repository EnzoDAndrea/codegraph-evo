// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Go declaration and physical call-site evidence.
use codegraph::{CodeGraph, EdgeType, NodeId, PropertyMap};
use codegraph_parser_api::{CodeIR, FunctionEntity, ParserError};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use tree_sitter::Node;

#[derive(Default)]
pub(crate) struct Evidence {
    declarations: Vec<Declaration>,
    sites: Vec<Site>,
    types: HashSet<String>,
    package_types: HashSet<(String, usize, usize)>,
    /// the package clause, struct fields by (struct, first line), interface
    /// shape by (interface, first line): non-method elements and type parameters, interface method signatures by
    /// (interface, its first line, method, method line).
    pub(crate) package: Option<String>,
    pub(crate) struct_fields: HashMap<(String, usize), std::collections::BTreeMap<String, String>>,
    pub(crate) interfaces: HashMap<(String, usize), (usize, bool)>,
    pub(crate) interface_methods: HashMap<(String, usize, String, usize), String>,
    /// embedded fields of a struct and embedded elements of an
    /// interface by (type, first line), in order: the package-local type name, or "" (qualified, generic, union…).
    pub(crate) struct_embedded: HashMap<(String, usize), Vec<String>>,
    /// `annotation_uses` of the struct tags of each struct type (`field:<name>`, key, value).
    pub(crate) struct_tags: HashMap<(String, usize), Vec<serde_json::Value>>,
    pub(crate) interface_embedded: HashMap<(String, usize), Vec<String>>,
    /// the file's import names, package-level variables and constants,
    /// and whether it has a dot import
    imports: HashMap<String, String>,
    global_values: HashSet<String>,
    /// the import paths of the file's dot imports (`import . "m/a"`)
    dot_imports: Vec<String>,
    /// something of the file could not be read: row and column of the first syntax error
    pub(crate) partial: Option<(usize, usize)>,
    /// what the file is built for (`//go:build …`, `_linux.go`), when not for everything
    pub(crate) build: Option<String>,
}
struct Declaration {
    /// names bound by the declaration itself and, for a closure, by the declarations enclosing it
    /// (never the file's imports and package values)
    own: HashSet<String>,
    start: usize,
    end: usize,
    kind: &'static str,
    receiver: Option<String>,
    bindings: HashSet<String>,
    receiver_types: HashMap<String, String>,
    /// the ranges of bytes where each name of `own` is in scope: from the end of its declaration
    /// to the end of the block or statement around it
    scopes: HashMap<String, Vec<(usize, usize)>>,
    /// (GO-02, GO-03) the types and type parameters the function declares: never the package's of that name
    local_types: HashSet<String>,
    /// normalised signature of a method declaration.
    signature: Option<String>,
    /// type parameter names in scope (never a package type).
    type_params: HashSet<String>,
    /// for a closure, the innermost enclosing declaration (function, method or closure).
    parent: Option<usize>,
}
struct Site {
    owner: usize,
    callee: String,
    expression: String,
    receiver: Option<String>,
    direct: bool,
    /// with explicit type arguments
    instantiated: bool,
    start: usize,
    end: usize,
    line: usize,
    /// the line of the called name (`x.\n\tf()`)
    name_line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
    /// `x.f.g(…)` with the declared type of `x`: (type of `x`, [f]).
    chain: Option<(String, Vec<String>)>,
}
/// `x`, `x.f`, `x.f.h` as (x, [f, h]).
fn selector_chain(node: Node<'_>, source: &[u8]) -> Option<(String, Vec<String>)> {
    match node.kind() {
        "identifier" => Some((text(node, source), Vec::new())),
        "selector_expression" => {
            let (root, mut fields) = selector_chain(node.child_by_field_name("operand")?, source)?;
            fields.push(text(node.child_by_field_name("field")?, source));
            Some((root, fields))
        }
        _ => None,
    }
}
/// type parameter names of a declaration (its own and those a generic receiver names).
fn type_parameter_names(node: Node<'_>, source: &[u8], out: &mut HashSet<String>) {
    if node.kind() == "type_parameter_declaration" {
        let mut cursor = node.walk();
        for name in node.children_by_field_name("name", &mut cursor) {
            out.insert(text(name, source));
        }
    }
    if node.kind() == "type_arguments" {
        fn identifiers(node: Node<'_>, source: &[u8], out: &mut HashSet<String>) {
            if node.kind() == "type_identifier" {
                out.insert(text(node, source));
            }
            for child in named(node) {
                identifiers(child, source, out);
            }
        }
        identifiers(node, source, out);
        return;
    }
    if matches!(node.kind(), "block" | "func_literal") {
        return;
    }
    for child in named(node) {
        type_parameter_names(child, source, out);
    }
}
fn text(node: Node<'_>, source: &[u8]) -> String {
    node.utf8_text(source).unwrap_or_default().to_owned()
}
fn named(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}
fn simple_type(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "type_identifier" => Some(text(node, source)),
        "pointer_type" => named(node).first().and_then(|n| simple_type(*n, source)),
        // `q.T`, resolved by the package pass through the file's imports
        "qualified_type" => {
            let package = node.child_by_field_name("package")?;
            let name = node.child_by_field_name("name")?;
            Some(format!("{}.{}", text(package, source), text(name, source)))
        }
        _ => None,
    }
}

/// the type a value builds: `T{…}`, `&T{…}`, `q.T{…}`, `&q.T{…}`.
fn literal_type(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "composite_literal" => simple_type(node.child_by_field_name("type")?, source),
        "unary_expression" if node.child_by_field_name("operator").is_some_and(|o| text(o, source) == "&") => {
            literal_type(node.child_by_field_name("operand")?, source)
        }
        "parenthesized_expression" => literal_type(*named(node).first()?, source),
        _ => None,
    }
}
impl Declaration {
    fn declare(&mut self, name: &str, from: usize, to: usize) {
        self.own.insert(name.to_owned());
        self.scopes.entry(name.to_owned()).or_default().push((from, to));
    }

    /// The name is one the function declares, in a scope that does not hold the byte `at`: there it is still the outer one.
    fn not_yet(&self, name: &str, at: usize) -> bool {
        self.scopes.get(name).is_some_and(|all| !all.iter().any(|(from, to)| *from <= at && at < *to))
    }
}
/// The end of the block or statement a declaration `node` is in.
fn scope_end(node: Node<'_>) -> usize {
    let mut n = node;
    while let Some(p) = n.parent() {
        if matches!(p.kind(), "block" | "if_statement" | "for_statement" | "expression_switch_statement" | "type_switch_statement" | "select_statement"
            | "expression_case" | "default_case" | "type_case" | "communication_case" | "function_declaration" | "method_declaration" | "func_literal" | "source_file") {
            return p.end_byte();
        }
        n = p;
    }
    usize::MAX
}
fn collect_bindings(node: Node<'_>, source: &[u8], d: &mut Declaration) {
    // Each declaration owns its own scope. Nested scopes may shadow a name;
    // without control-flow proof the enclosing scope stays conservative.
    // (nor the names a function type or an interface gives to parameters: `var hook func(fs fs.FS)`)
    if matches!(node.kind(), "func_literal" | "function_literal" | "function_type" | "method_elem" | "method_spec") {
        return;
    }
    if matches!(
        node.kind(),
        "parameter_declaration" | "variadic_parameter_declaration" | "var_spec" | "const_spec"
    ) {
        let ty = node
            .child_by_field_name("type")
            .and_then(|n| simple_type(n, source))
            // `var x = T{…}` (one name, one literal value)
            .or_else(|| {
                // (R2-GO-03: a variable written with another type is not of the type of its value)
                if node.child_by_field_name("type").is_some() {
                    return None;
                }
                let values = node.child_by_field_name("value").map(named).unwrap_or_default();
                match values.as_slice() {
                    [one] => literal_type(*one, source),
                    _ => None,
                }
            });
        let mut cursor = node.walk();
        for name in node.children_by_field_name("name", &mut cursor) {
            let name = text(name, source);
            // (a parameter is in scope in the whole body, a variable after its declaration)
            if matches!(node.kind(), "var_spec" | "const_spec") {
                d.declare(&name, node.end_byte(), scope_end(node));
            } else {
                d.declare(&name, 0, usize::MAX);
            }
            if d.bindings.insert(name.clone()) {
                if let Some(ty) = ty.as_ref().filter(|ty| !d.local_types.contains(*ty)) {
                    d.receiver_types.insert(name, ty.clone());
                }
            } else {
                d.receiver_types.remove(&name);
            }
        }
    }
    if matches!(
        node.kind(),
        "type_spec" | "type_alias" | "type_parameter_declaration"
    ) {
        let mut cursor = node.walk();
        for name in node.children_by_field_name("name", &mut cursor) {
            let name = text(name, source);
            if node.kind() == "type_parameter_declaration" {
                d.declare(&name, 0, usize::MAX);
            } else {
                d.declare(&name, name_start(node), scope_end(node));
            }
            d.bindings.insert(name.clone());
            d.local_types.insert(name.clone());
            d.receiver_types.retain(|_, ty| ty != &name);
        }
    }
    if matches!(
        node.kind(),
        "short_var_declaration" | "range_clause" | "receive_statement"
    ) {
        if let Some(left) = node.child_by_field_name("left") {
            // `x := T{…}` / `x := &T{…}` (same position on both sides)
            let values: Vec<Node<'_>> = (node.kind() == "short_var_declaration")
                .then(|| node.child_by_field_name("right"))
                .flatten()
                .map(|r| if r.kind() == "expression_list" { named(r) } else { vec![r] })
                .unwrap_or_default();
            let names: Vec<Node<'_>> = if left.kind() == "expression_list" { named(left) } else { vec![left] };
            for (i, name) in names.into_iter().enumerate() {
                if name.kind() == "identifier" {
                    let name = text(name, source);
                    d.declare(&name, if node.kind() == "short_var_declaration" { node.end_byte() } else { node.start_byte() }, scope_end(node));
                    let fresh = d.bindings.insert(name.clone());
                    match values.get(i).and_then(|v| literal_type(*v, source)) {
                        Some(ty) if fresh && !d.local_types.contains(&ty) => {
                            d.receiver_types.insert(name, ty);
                        }
                        _ => {
                            d.receiver_types.remove(&name);
                        }
                    }
                }
            }
        }
    }
    // (GO-01) `switch x := y.(type)` binds `x`, with a type that depends on the case
    if node.kind() == "type_switch_statement" {
        for alias in node.child_by_field_name("alias").into_iter().flat_map(|a| if a.kind() == "expression_list" { named(a) } else { vec![a] }) {
            let name = text(alias, source);
            d.declare(&name, alias.start_byte(), node.end_byte());
            d.bindings.insert(name.clone());
            d.receiver_types.remove(&name);
        }
    }
    // Assignments invalidate inferred receiver types. This includes a parameter
    // reassigned from an interface/function value or another unproven binding.
    if node.kind() == "assignment_statement" {
        if let Some(left) = node.child_by_field_name("left") {
            for name in named(left) {
                if name.kind() == "identifier" {
                    d.receiver_types.remove(&text(name, source));
                }
            }
        }
    }
    for child in named(node) {
        collect_bindings(child, source, d);
    }
}
fn name_start(node: Node<'_>) -> usize {
    node.child_by_field_name("name").map_or(node.start_byte(), |n| n.start_byte())
}
impl Evidence {
    pub(crate) fn collect(root: Node<'_>, source: &[u8], ir: &mut CodeIR) -> Self {
        let mut evidence = Self::default();
        let imports = crate::signature::imports(root, source);
        evidence.package = named(root)
            .into_iter()
            .find(|n| n.kind() == "package_clause")
            .and_then(|n| named(n).into_iter().next())
            .map(|n| text(n, source));
        // Preserve the visitor's declaration ordering, checking exact source ranges.
        let declaration_nodes: Vec<_> = named(root)
            .into_iter()
            .filter(|n| matches!(n.kind(), "function_declaration" | "method_declaration"))
            .collect();
        assert_eq!(
            declaration_nodes.len(),
            ir.functions.len(),
            "Go declaration evidence mismatch"
        );
        for (function, node) in ir.functions.iter().zip(declaration_nodes) {
            assert_eq!(node.start_position().row + 1, function.line_start);
            assert!(node
                .child_by_field_name("name")
                .is_some_and(|name| text(name, source) == function.name));
            let mut d = Declaration {
                own: HashSet::new(),
                start: node.start_byte(),
                end: node.end_byte(),
                kind: "declaration",
                receiver: function.parent_class.clone(),
                bindings: HashSet::new(),
                receiver_types: HashMap::new(),
                scopes: HashMap::new(),
                local_types: HashSet::new(),
                signature: (node.kind() == "method_declaration")
                    .then(|| crate::signature::method_signature(node, source, &imports))
                    .flatten(),
                type_params: HashSet::new(),
                parent: None,
            };
            type_parameter_names(node, source, &mut d.type_params);
            // (R2-GO-02: the ones a generic receiver names hide the types of the package too)
            d.local_types.extend(d.type_params.iter().cloned());
            collect_bindings(node, source, &mut d);
            evidence.declarations.push(d);
        }
        fn types(node: Node<'_>, source: &[u8], set: &mut HashSet<String>) {
            if matches!(node.kind(), "type_spec" | "type_alias") {
                if let Some(name) = node.child_by_field_name("name") {
                    set.insert(text(name, source));
                }
            }
            for child in named(node) {
                types(child, source, set);
            }
        }
        for child in named(root)
            .into_iter()
            .filter(|n| n.kind() == "type_declaration")
        {
            types(child, source, &mut evidence.types);
            for spec in named(child)
                .into_iter()
                .filter(|n| matches!(n.kind(), "type_spec" | "type_alias"))
            {
                if let Some(name) = spec.child_by_field_name("name") {
                    evidence.package_types.insert((
                        text(name, source),
                        spec.start_position().row + 1,
                        spec.end_position().row + 1,
                    ));
                    evidence.package_facts(spec, &text(name, source), source, &imports);
                }
            }
        }
        // Imports and package variables occupy file/package bindings too. They
        // can shadow predeclared conversions and package-level function names.
        let mut globals = Declaration {
            own: HashSet::new(),
            start: 0,
            end: source.len(),
            kind: "package",
            receiver: None,
            bindings: HashSet::new(),
            receiver_types: HashMap::new(),
            scopes: HashMap::new(),
            local_types: HashSet::new(),
            signature: None,
            type_params: HashSet::new(),
            parent: None,
        };
        for child in named(root) {
            if matches!(child.kind(), "var_declaration" | "const_declaration") {
                collect_bindings(child, source, &mut globals);
            }
            if child.kind() == "import_declaration" {
                fn imports(node: Node<'_>, source: &[u8], bindings: &mut HashSet<String>) {
                    if node.kind() == "import_spec" {
                        if let Some(name) = node.child_by_field_name("name") {
                            bindings.insert(text(name, source));
                        } else if let Some(path) = node.child_by_field_name("path") {
                            let value = text(path, source);
                            let value = value.trim_matches('"').trim_matches('`');
                            if let Some(alias) = value.rsplit('/').next() {
                                bindings.insert(alias.to_owned());
                            }
                        }
                    }
                    for child in named(node) {
                        imports(child, source, bindings);
                    }
                }
                imports(child, source, &mut globals.bindings);
            }
        }
        evidence.global_values = globals.own.clone();
        evidence.imports = imports.clone();
        evidence.dot_imports = {
            fn dots(node: Node<'_>, source: &[u8], out: &mut Vec<String>) {
                if node.kind() == "import_spec" && node.child_by_field_name("name").is_some_and(|n| text(n, source) == ".") {
                    if let Some(path) = node.child_by_field_name("path") {
                        out.push(text(path, source).trim_matches('"').trim_matches('`').to_owned());
                    }
                }
                for c in named(node) {
                    dots(c, source, out);
                }
            }
            let mut out = Vec::new();
            for n in named(root).into_iter().filter(|n| n.kind() == "import_declaration") {
                dots(n, source, &mut out);
            }
            out
        };
        for d in &mut evidence.declarations {
            d.bindings.extend(globals.bindings.clone());
        }
        evidence.walk(root, source, ir, None);
        for d in &mut evidence.declarations {
            d.bindings.extend(globals.bindings.clone());
        }
        evidence
    }
    fn walk(&mut self, node: Node<'_>, source: &[u8], ir: &mut CodeIR, owner: Option<usize>) {
        let mut owner = owner;
        if matches!(node.kind(), "function_declaration" | "method_declaration") {
            owner = self
                .declarations
                .iter()
                .position(|d| d.start == node.start_byte() && d.end == node.end_byte());
        } else if matches!(node.kind(), "func_literal" | "function_literal") {
            let index = ir.functions.len();
            let mut f = FunctionEntity::new(
                format!("<closure@{}>", node.start_byte()),
                node.start_position().row + 1,
                node.end_position().row + 1,
            );
            f.visibility = "private".to_owned();
            f.signature = text(node, source)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            let mut d = Declaration {
                own: owner.map(|i| self.declarations[i].own.clone()).unwrap_or_default(),
                start: node.start_byte(),
                end: node.end_byte(),
                kind: "closure",
                receiver: None,
                bindings: owner
                    .map(|i| self.declarations[i].bindings.clone())
                    .unwrap_or_default(),
                receiver_types: owner
                    .map(|i| self.declarations[i].receiver_types.clone())
                    .unwrap_or_default(),
                scopes: owner.map(|i| self.declarations[i].scopes.clone()).unwrap_or_default(),
                local_types: owner.map(|i| self.declarations[i].local_types.clone()).unwrap_or_default(),
                signature: None,
                type_params: owner
                    .map(|i| self.declarations[i].type_params.clone())
                    .unwrap_or_default(),
                parent: owner,
            };
            // Collect the literal's parameters and body without the nested-scope barrier.
            for child in named(node) {
                collect_bindings(child, source, &mut d);
            }
            ir.functions.push(f);
            self.declarations.push(d);
            owner = Some(index);
        }
        let generic = (node.kind() == "type_conversion_expression")
            .then(|| node.child_by_field_name("type"))
            .flatten()
            .filter(|n| n.kind() == "generic_type")
            .filter(|n| {
                // a base name bound in the declaration (`handlers, ok := …`) hides the
                // file's type of that name: `handlers[i](x)` is a call, not a conversion
                !n.child_by_field_name("type").is_some_and(|base| {
                    let name = text(base, source);
                    self.types.contains(&name)
                        && !owner.is_some_and(|i| self.declarations[i].bindings.contains(&name))
                })
            });
        if node.kind() == "call_expression" || generic.is_some() {
            let function = generic
                .or_else(|| node.child_by_field_name("function"))
                .expect("Go invocation has expression");
            // `f[T]()`, `lib.F[T](x)` call the function with explicit type arguments
            let mut instantiated = false;
            let written = text(function, source);
            let function = if function.kind() == "index_expression" {
                match function.child_by_field_name("operand").filter(|o| matches!(o.kind(), "identifier" | "selector_expression")) {
                    // (an element of a variable is called through it)
                    Some(operand) if !(operand.kind() == "identifier" && (self.global_values.contains(&text(operand, source))
                        || owner.is_some_and(|i| self.declarations[i].own.contains(&text(operand, source))))) => {
                        instantiated = true;
                        operand
                    }
                    _ => function,
                }
            } else {
                function
            };
            let (callee, receiver, direct) = match function.kind() {
                "identifier" => (text(function, source), None, true),
                "generic_type" if function.child_by_field_name("type").is_some_and(|b| b.kind() == "qualified_type") => {
                    let base = function.child_by_field_name("type").expect("a qualified type");
                    instantiated = true;
                    (
                        base.child_by_field_name("name").map(|n| text(n, source)).unwrap_or_default(),
                        base.child_by_field_name("package").map(|n| text(n, source)),
                        true,
                    )
                }
                "generic_type" => {
                    instantiated = true;
                    let base = function.child_by_field_name("type");
                    (
                        base.map(|n| text(n, source)).unwrap_or_default(),
                        None,
                        base.is_some_and(|n| matches!(n.kind(), "type_identifier" | "identifier")),
                    )
                }
                "selector_expression" => (
                    function
                        .child_by_field_name("field")
                        .map(|n| text(n, source))
                        .unwrap_or_default(),
                    function
                        .child_by_field_name("operand")
                        .map(|n| text(n, source)),
                    true,
                ),
                _ => (text(function, source), None, false),
            };
            let owner = owner.unwrap_or_else(|| {
                if let Some(i) = self
                    .declarations
                    .iter()
                    .position(|d| d.kind == "package_initializer")
                {
                    return i;
                }
                let i = ir.functions.len();
                ir.functions.push(FunctionEntity::new(
                    "<package-init>",
                    1,
                    source.split_inclusive(|b| *b == b'\n').count().max(1),
                ));
                self.declarations.push(Declaration {
                    own: HashSet::new(),
                    start: 0,
                    end: source.len(),
                    kind: "package_initializer",
                    receiver: None,
                    bindings: HashSet::new(),
                    receiver_types: HashMap::new(),
                    scopes: HashMap::new(),
                    local_types: HashSet::new(),
                    signature: None,
                    type_params: HashSet::new(),
                    parent: None,
                });
                i
            });
            let chain = (function.kind() == "selector_expression")
                .then(|| function.child_by_field_name("operand"))
                .flatten()
                .and_then(|operand| selector_chain(operand, source))
                .and_then(|(root, fields)| {
                    let d = &self.declarations[owner];
                    let ty = d.receiver_types.get(&root).filter(|_| !d.not_yet(&root, node.start_byte()))?;
                    (!d.type_params.contains(ty)).then(|| (ty.clone(), fields))
                });
            self.sites.push(Site {
                chain,
                owner,
                callee,
                instantiated,
                expression: written,
                receiver,
                direct,
                start: node.start_byte(),
                end: node.end_byte(),
                line: node.start_position().row + 1,
                name_line: function.child_by_field_name("field").unwrap_or(function).start_position().row + 1,
                column: node.start_position().column + 1,
                end_line: node.end_position().row + 1,
                end_column: node.end_position().column + 1,
            });
        }
        for child in named(node) {
            self.walk(child, source, ir, owner);
        }
    }
    fn resolve(&self, ir: &CodeIR, site: &Site) -> Result<Option<usize>, &'static str> {
        if !site.direct {
            return Err("indirect");
        }
        let owner = &self.declarations[site.owner];
        if site.receiver.is_none() && owner.bindings.contains(&site.callee) && !owner.not_yet(&site.callee, site.start) {
            return Err("shadowed_binding");
        }
        if site.receiver.is_none() && self.types.contains(&site.callee) {
            // This exact file proves the package type binding. Predeclared
            // scalar names alone are not proof: another package file can shadow them.
            return Ok(None);
        }
        let receiver_type = if let Some(receiver) = &site.receiver {
            Some(
                owner
                    .receiver_types
                    .get(receiver)
                    .filter(|_| !owner.not_yet(receiver, site.start))
                    .ok_or("unknown_receiver")?,
            )
        } else {
            None
        };
        let candidates: Vec<_> = ir
            .functions
            .iter()
            .zip(&self.declarations)
            .enumerate()
            .filter(|(_, (f, d))| {
                d.kind == "declaration"
                    && f.name == site.callee
                    && match receiver_type {
                        Some(ty) => d.receiver.as_ref() == Some(ty),
                        None => d.receiver.is_none(),
                    }
            })
            .map(|(index, _)| index)
            .collect();
        match candidates.as_slice() {
            [index] => Ok(Some(*index)),
            [] => Err("external_or_unproven_binding"),
            _ => Err("ambiguous_declaration"),
        }
    }
    /// struct fields of a package-local type and interface shapes.
    fn package_facts(&mut self, spec: Node<'_>, name: &str, source: &[u8], imports: &HashMap<String, String>) {
        let line = spec.start_position().row + 1;
        let generic = spec.child_by_field_name("type_parameters").is_some();
        let Some(ty) = spec.child_by_field_name("type") else { return };
        if ty.kind() == "struct_type" {
            let tags = struct_tags(ty, source);
            if !tags.is_empty() {
                self.struct_tags.insert((name.to_owned(), line), tags);
            }
        }
        match ty.kind() {
            "struct_type" if !generic => {
                let mut fields = std::collections::BTreeMap::new();
                let mut embedded = Vec::new();
                for list in named(ty).into_iter().filter(|n| n.kind() == "field_declaration_list") {
                    for field in named(list).into_iter().filter(|n| n.kind() == "field_declaration") {
                        let Some(field_type) = field.child_by_field_name("type") else { continue };
                        let local = crate::signature::local_type_name(field_type, source);
                        // a field without names is embedded (`E`, `*E`, `p.E`, `E[T]`)
                        if field.child_by_field_name("name").is_none() {
                            // `p.E` / `*p.E` as `p.E`
                            embedded.push(crate::signature::embedded_type_name(field_type, source).unwrap_or_default());
                        }
                        let mut cursor = field.walk();
                        for field_name in field.children_by_field_name("name", &mut cursor) {
                            // A field of another type is known to exist but is not followed.
                            fields.insert(text(field_name, source), local.clone().unwrap_or_default());
                        }
                    }
                }
                self.struct_fields.insert((name.to_owned(), line), fields);
                self.struct_embedded.insert((name.to_owned(), line), embedded);
            }
            "interface_type" => {
                let elements = named(ty);
                let others = elements
                    .iter()
                    .filter(|n| !matches!(n.kind(), "method_elem" | "method_spec" | "comment"))
                    .count();
                self.interfaces.insert((name.to_owned(), line), (others, generic));
                // an embedded interface is a type element of one package-local name
                let embedded: Vec<String> = elements
                    .iter()
                    .filter(|n| !matches!(n.kind(), "method_elem" | "method_spec" | "comment"))
                    .map(|n| {
                        let parts = named(*n);
                        match (n.kind(), parts.as_slice()) {
                            ("type_elem", [only]) if only.kind() == "type_identifier" => {
                                crate::signature::local_type_name(*only, source).unwrap_or_default()
                            }
                            ("type_identifier", _) => crate::signature::local_type_name(*n, source).unwrap_or_default(),
                            // an interface of another package, `q.I`
                            ("type_elem", [only]) if only.kind() == "qualified_type" => {
                                crate::signature::embedded_type_name(*only, source).unwrap_or_default()
                            }
                            ("qualified_type", _) => crate::signature::embedded_type_name(*n, source).unwrap_or_default(),
                            _ => String::new(),
                        }
                    })
                    .collect();
                self.interface_embedded.insert((name.to_owned(), line), embedded);
                for method in elements.iter().filter(|n| matches!(n.kind(), "method_elem" | "method_spec")) {
                    let (Some(method_name), Some(signature)) = (
                        method.child_by_field_name("name"),
                        crate::signature::method_signature(*method, source, imports),
                    ) else {
                        continue;
                    };
                    self.interface_methods.insert(
                        (name.to_owned(), line, text(method_name, source), method.start_position().row + 1),
                        signature,
                    );
                }
            }
            _ => {}
        }
    }
    pub(crate) fn is_package_type(&self, name: &str, start: usize, end: usize) -> bool {
        self.package_types.contains(&(name.to_owned(), start, end))
    }
    pub(crate) fn map(
        &self,
        ir: &CodeIR,
        graph: &mut CodeGraph,
        path: &Path,
        ids: &[NodeId],
    ) -> Result<(), ParserError> {
        if ids.len() != self.declarations.len() {
            return Err(ParserError::GraphError(
                "Invalid Go declaration evidence".to_owned(),
            ));
        }
        let mut unresolved = vec![Vec::new(); ids.len()];
        for site in &self.sites {
            let id = format!(
                "{}:{}:{}:{}:{}",
                path.display(),
                site.line,
                site.column,
                site.end_line,
                site.end_column
            );
            match self.resolve(ir,site){
                Ok(Some(index))=>{let properties=PropertyMap::new().with("resolver","go_local_v1").with("resolved_by","go_local_v1").with("resolver_evidence_version",1i64).with("resolution_status","resolved_static").with("binding",site.expression.clone()).with("is_direct",true).with("call_site_id",id).with("call_site_line",site.name_line as i64).with("call_site_column",site.column as i64).with("call_site_end_line",site.end_line as i64).with("call_site_end_column",site.end_column as i64).with("call_site_start_byte",site.start as i64).with("call_site_end_byte",site.end as i64);
                    graph.add_edge(ids[site.owner],ids[index],EdgeType::Calls,properties).map_err(|e|ParserError::GraphError(e.to_string()))?;},
                Ok(None)=>{},
                Err(reason)=>{
                    let mut value=serde_json::json!({"callee":site.expression,"callerName":ir.functions[site.owner].name,"line":site.line,"column":site.column,"endLine":site.end_line,"endColumn":site.end_column,"startByte":site.start,"endByte":site.end,"callSiteId":id,"isDirect":site.direct,"reason":reason});
                    // the declared receiver type and field path, for the package pass.
                    if let (Some((ty, fields)), "unknown_receiver" | "external_or_unproven_binding") = (&site.chain, reason) {
                        value["receiverType"] = serde_json::json!(ty);
                        value["receiverFields"] = serde_json::json!(fields);
                        value["method"] = serde_json::json!(site.callee);
                    }
                    if site.name_line != site.line {
                        value["nameLine"] = serde_json::json!(site.name_line);
                    }
                    let d = &self.declarations[site.owner];
                    let unbound = |name: &str| (!d.own.contains(name) || d.not_yet(name, site.start)) && !self.global_values.contains(name);
                    // `f(…)` bound to nothing of the file: a function of the package
                    if site.receiver.is_none()
                        && reason == "external_or_unproven_binding"
                        && (site.expression == site.callee || site.instantiated)
                        && unbound(&site.callee)
                        && !self.imports.contains_key(&site.callee)
                    {
                        value["packageFunction"] = serde_json::json!(site.callee);
                        // the file's dot imports may bring the name too
                        if !self.dot_imports.is_empty() {
                            value["dotImports"] = serde_json::json!(self.dot_imports);
                        }
                    }
                    // `q.F(…)` with `q` an import of the file, not shadowed
                    if let Some(q) = &site.receiver {
                        let identifier = !q.is_empty() && q.chars().all(|c| c.is_alphanumeric() || c == '_');
                        if identifier && site.chain.is_none() && unbound(q) {
                            if let Some(path) = self.imports.get(q) {
                                value["qualifier"] = serde_json::json!(q);
                                value["importPath"] = serde_json::json!(path);
                                value["method"] = serde_json::json!(site.callee);
                            }
                        }
                    }
                    unresolved[site.owner].push(value)
                },
            }
        }
        for (index, sites) in unresolved.into_iter().enumerate() {
            let node = graph
                .get_node(ids[index])
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            let d = &self.declarations[index];
            let names: Vec<_> = sites
                .iter()
                .filter_map(|s| s["callee"].as_str().map(str::to_owned))
                .collect();
            let mut properties = node
                .properties
                .clone()
                .with("language", "go")
                .with("declaration_start_byte", d.start as i64)
                .with("declaration_end_byte", d.end as i64)
                .with("unresolved_count", sites.len() as i64)
                .with("unresolved_calls", names)
                .with(
                    "unresolved_call_sites",
                    serde_json::to_string(&sites)
                        .map_err(|e| ParserError::GraphError(e.to_string()))?,
                );
            if d.kind != "declaration" {
                properties = properties
                    .with("is_synthetic", true)
                    .with("execution_scope_kind", d.kind);
            }
            if let Some(receiver) = &d.receiver {
                properties = properties.with("receiver_type", receiver.clone());
            }
            if let Some(signature) = &d.signature {
                properties = properties.with("go_method_signature", signature.clone());
            }
            graph
                .update_node_properties(ids[index], properties)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
        // a closure belongs to the innermost enclosing function, method or closure, not to
        // the file; a closure of a package-level initializer stays where the mapper put it.
        for (index, d) in self.declarations.iter().enumerate() {
            let Some(parent) = d.parent.filter(|p| matches!(self.declarations[*p].kind, "declaration" | "closure")) else {
                continue;
            };
            let error = |e: codegraph::GraphError| ParserError::GraphError(e.to_string());
            let incoming = graph.get_neighbors(ids[index], codegraph::Direction::Incoming).map_err(error)?;
            for container in incoming {
                for edge in graph.get_edges_between(container, ids[index]).map_err(error)? {
                    if graph.get_edge(edge).map_err(error)?.edge_type == EdgeType::Contains {
                        graph.delete_edge(edge).map_err(error)?;
                    }
                }
            }
            graph
                .add_edge(ids[parent], ids[index], EdgeType::Contains, PropertyMap::new())
                .map_err(error)?;
        }
        Ok(())
    }
}

/// the tags of a struct's fields (`json:"name,omitempty" db:"n"`) as
/// `{element: field:<name>, annotation: key, value}`; an embedded field is named by its type; text only (a tag key
/// declares nothing in the code).
fn struct_tags(ty: Node<'_>, source: &[u8]) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for list in named(ty).into_iter().filter(|n| n.kind() == "field_declaration_list") {
        for field in named(list).into_iter().filter(|n| n.kind() == "field_declaration") {
            let Some(tag) = field.child_by_field_name("tag") else { continue };
            let raw = text(tag, source);
            let body = if raw.starts_with('`') {
                raw.trim_matches('`').to_owned()
            } else {
                serde_json::from_str::<String>(&raw).unwrap_or_default()
            };
            let mut names: Vec<String> = {
                let mut cursor = field.walk();
                field.children_by_field_name("name", &mut cursor).map(|n| text(n, source)).collect()
            };
            if names.is_empty() {
                if let Some(t) = field.child_by_field_name("type") {
                    let t = text(t, source);
                    let t = t.trim_start_matches('*');
                    names.push(t[..t.find('[').unwrap_or(t.len())].rsplit('.').next().unwrap_or(t).to_owned());
                }
            }
            // `key:"value"` pairs, the Go `reflect.StructTag` convention
            let mut pairs = Vec::new();
            let mut rest = body.trim_start();
            while let Some(colon) = rest.find(":\"") {
                let key = rest[..colon].trim();
                if key.is_empty() || key.contains(|c: char| c.is_whitespace() || c == '"') {
                    break;
                }
                let after = &rest[colon + 2..];
                let mut end = None;
                let mut escaped = false;
                for (i, c) in after.char_indices() {
                    match c {
                        '\\' if !escaped => escaped = true,
                        '"' if !escaped => {
                            end = Some(i);
                            break;
                        }
                        _ => escaped = false,
                    }
                }
                let Some(end) = end else { break };
                pairs.push((key.to_owned(), after[..end].to_owned()));
                rest = after[end + 1..].trim_start();
            }
            for name in &names {
                for (key, value) in &pairs {
                    out.push(serde_json::json!({"element": format!("field:{name}"), "annotation": key, "value": value}));
                }
            }
        }
    }
    out
}

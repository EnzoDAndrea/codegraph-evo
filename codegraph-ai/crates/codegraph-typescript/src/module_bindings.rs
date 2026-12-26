// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! original ESM and CommonJS value bindings,
//! never nominal dispatch.
use crate::evidence::SourceRange;
use codegraph::{CodeGraph, NodeId, NodeType};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use tree_sitter::Node;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ModuleBindings {
    imports: Vec<Import>,
    exports: Vec<Export>,
    locals: BTreeMap<String, Vec<Target>>,
    /// the file is evaluated as a CommonJS module.
    #[serde(default)]
    pub(crate) commonjs: bool,
    /// D4: an export write is not provable, so no CommonJS export resolves.
    #[serde(default, rename = "commonjsOpaque")]
    commonjs_opaque: bool,
    /// start bytes of the `var`/`let` require declarators that count as `const`.
    #[serde(default, rename = "letRequires", skip_serializing_if = "Vec::is_empty")]
    let_requires: Vec<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Import {
    local: String,
    imported: String,
    source: String,
    type_only: bool,
    /// D3: bound by a `const … = require(…)`; resolved with Node order.
    #[serde(default)]
    commonjs: bool,
    /// D3b: block scope `[start, end)` of a function-scoped binding; `None` at top level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<[usize; 2]>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Export {
    exported: String,
    local: String,
    source: Option<String>,
    type_only: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Target {
    start: usize,
    end: usize,
    class: bool,
}
fn text(node: Node, source: &[u8]) -> String {
    node.utf8_text(source).unwrap_or("").to_owned()
}
fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    let result = node.named_children(&mut cursor).collect();
    result
}
fn keyword(node: Node, word: &str) -> bool {
    let mut cursor = node.walk();
    let result = node.children(&mut cursor).any(|n| n.kind() == word);
    result
}
fn name(node: Node, field: &str, source: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .map(|n| text(n, source).trim_matches(['\'', '"']).to_owned())
}
fn value(mut node: Node) -> Node {
    loop {
        if matches!(
            node.kind(),
            "as_expression"
                | "satisfies_expression"
                | "parenthesized_expression"
                | "non_null_expression"
        ) {
            if let Some(inner) = node.named_child(0) {
                node = inner;
                continue;
            }
        }
        return node;
    }
}
/// `require(L)` with `L` a plain string or substitution-free template.
pub(crate) fn require_specifier(node: Node, source: &[u8]) -> Option<String> {
    if node.kind() != "call_expression" {
        return None;
    }
    let callee = node.child_by_field_name("function")?;
    if callee.kind() != "identifier" || text(callee, source) != "require" {
        return None;
    }
    let arguments: Vec<_> = children(node.child_by_field_name("arguments")?)
        .into_iter()
        .filter(|n| n.kind() != "comment")
        .collect();
    let [argument] = arguments.as_slice() else {
        return None;
    };
    let literal = match argument.kind() {
        "string" | "template_string" => {
            if children(*argument)
                .iter()
                .any(|n| matches!(n.kind(), "escape_sequence" | "template_substitution"))
            {
                return None;
            }
            let raw = text(*argument, source);
            raw.get(1..raw.len().saturating_sub(1))?.to_owned()
        }
        _ => return None,
    };
    (!literal.is_empty()).then_some(literal)
}

/// D3: the provable `require` forms of a declarator value, with the imported member.
fn require_value(node: Node, source: &[u8]) -> Option<(String, Option<String>)> {
    let node = value(node);
    if let Some(specifier) = require_specifier(node, source) {
        return Some((specifier, None));
    }
    if node.kind() != "member_expression" {
        return None;
    }
    let property = node.child_by_field_name("property")?;
    let object = value(node.child_by_field_name("object")?);
    (property.kind() == "property_identifier")
        .then(|| require_specifier(object, source).map(|s| (s, Some(text(property, source)))))
        .flatten()
}

/// D3: `(local, imported)` pairs of a supported binding pattern; `None` if unsupported.
fn require_pattern(pattern: Node, source: &[u8]) -> Option<Vec<(String, Option<String>)>> {
    match pattern.kind() {
        "identifier" => Some(vec![(text(pattern, source), None)]),
        "object_pattern" => {
            let mut names = Vec::new();
            for property in children(pattern).into_iter().filter(|n| n.kind() != "comment") {
                match property.kind() {
                    "shorthand_property_identifier_pattern" => {
                        let name = text(property, source);
                        names.push((name.clone(), Some(name)));
                    }
                    "pair_pattern" => {
                        let key = property.child_by_field_name("key")?;
                        let local = property.child_by_field_name("value")?;
                        if key.kind() != "property_identifier" || local.kind() != "identifier" {
                            return None;
                        }
                        names.push((text(local, source), Some(text(key, source))));
                    }
                    _ => return None,
                }
            }
            Some(names)
        }
        _ => None,
    }
}

/// D3/D3b binding test shared with the visitor: a `const` declarator whose value is
/// a provable `require` form and whose pattern is supported.
pub(crate) fn immutable_require_binding(declarator: Node, source: &[u8]) -> bool {
    declarator.kind() == "variable_declarator"
        && declarator.parent().is_some_and(|declaration| {
            declaration.kind() == "lexical_declaration" && keyword(declaration, "const")
        })
        && declarator
            .child_by_field_name("value")
            .and_then(|v| require_value(v, source))
            .is_some()
        && declarator
            .child_by_field_name("name")
            .and_then(|p| require_pattern(p, source))
            .is_some()
}

/// the names a binding pattern binds.
fn pattern_names(node: Node, source: &[u8], out: &mut Vec<String>) {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => out.push(text(node, source)),
        "pair_pattern" => {
            if let Some(value) = node.child_by_field_name("value") {
                pattern_names(value, source, out);
            }
        }
        "assignment_pattern" | "object_assignment_pattern" => {
            if let Some(left) = node.child_by_field_name("left") {
                pattern_names(left, source, out);
            }
        }
        "object_pattern" | "array_pattern" | "rest_pattern" => {
            for child in children(node) {
                pattern_names(child, source, out);
            }
        }
        _ => {}
    }
}

/// the `var`/`let` declarators with a provable `require` value and supported pattern that
/// count as `const`: a top-level `var`/`let` or a nested `let`, whose names are never written again in the file (any
/// scope: assignment, update, `for … in/of` target, another declarator, a function/class declaration), in a file
/// without a direct `eval` call or a `with` statement.
fn let_require_declarators(root: Node, source: &[u8]) -> Vec<usize> {
    let mut written: HashSet<String> = HashSet::new();
    let mut declared: HashMap<String, usize> = HashMap::new();
    let mut candidates: Vec<(usize, Vec<String>)> = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "with_statement" => return Vec::new(),
            "call_expression"
                if node.child_by_field_name("function").is_some_and(|f| f.kind() == "identifier" && text(f, source) == "eval") =>
            {
                return Vec::new();
            }
            "assignment_expression" | "augmented_assignment_expression" | "for_in_statement" => {
                if let Some(left) = node.child_by_field_name("left") {
                    let mut names = Vec::new();
                    pattern_names(left, source, &mut names);
                    written.extend(names);
                }
            }
            "update_expression" => {
                if let Some(argument) = node.child_by_field_name("argument").filter(|a| a.kind() == "identifier") {
                    written.insert(text(argument, source));
                }
            }
            "function_declaration" | "generator_function_declaration" | "class_declaration" | "abstract_class_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    *declared.entry(text(name, source)).or_default() += 1;
                }
            }
            "variable_declarator" => {
                let mut names = Vec::new();
                if let Some(pattern) = node.child_by_field_name("name") {
                    pattern_names(pattern, source, &mut names);
                }
                for name in &names {
                    *declared.entry(name.clone()).or_default() += 1;
                }
                let declaration = node.parent();
                let top = declaration.and_then(|d| d.parent()).is_some_and(|p| p.kind() == "program");
                let accepted_kind = declaration.is_some_and(|d| {
                    (d.kind() == "variable_declaration" && top) || (d.kind() == "lexical_declaration" && keyword(d, "let"))
                });
                let provable = node.child_by_field_name("value").and_then(|v| require_value(v, source)).is_some()
                    && node.child_by_field_name("name").and_then(|p| require_pattern(p, source)).is_some();
                if accepted_kind && provable {
                    candidates.push((node.start_byte(), names));
                }
            }
            _ => {}
        }
        stack.extend(children(node));
    }
    candidates
        .into_iter()
        .filter(|(_, names)| names.iter().all(|n| !written.contains(n) && declared.get(n) == Some(&1)))
        .map(|(start, _)| start)
        .collect()
}

/// D3/D3b: the imports of a supported require declarator, scoped when `scope` is set.
fn require_imports(variable: Node, source: &[u8], scope: Option<[usize; 2]>) -> Vec<Import> {
    let (module, member) = variable
        .child_by_field_name("value")
        .and_then(|v| require_value(v, source))
        .unwrap();
    let pattern = variable.child_by_field_name("name").unwrap();
    let mut imports = Vec::new();
    for (local, imported) in require_pattern(pattern, source).unwrap() {
        let imported = match (member.clone(), imported) {
            (None, None) => "=".to_owned(),
            (None, Some(property)) | (Some(property), None) => property,
            // `const {a} = require(L).m`: nested member, not modelled.
            (Some(_), Some(_)) => continue,
        };
        imports.push(Import { local, imported, source: module.clone(), type_only: false, commonjs: true, scope });
    }
    imports
}

/// D1: names bound by top-level declarations (functions, classes, variables).
fn declares_top_level(root: Node, source: &[u8], names: &[&str]) -> bool {
    children(root).into_iter().any(|node| match node.kind() {
        "function_declaration" | "generator_function_declaration" | "class_declaration" => node
            .child_by_field_name("name")
            .is_some_and(|n| names.contains(&text(n, source).as_str())),
        "lexical_declaration" | "variable_declaration" => children(node)
            .into_iter()
            .filter(|n| n.kind() == "variable_declarator")
            .filter_map(|n| n.child_by_field_name("name"))
            .any(|p| {
                names
                    .iter()
                    .any(|name| crate::evidence::pattern_contains(p, source, name))
            }),
        _ => false,
    })
}

/// D4: the root identifier of a member chain (`module.exports.x` → `module`).
fn member_root(mut node: Node, source: &[u8]) -> Option<String> {
    while matches!(node.kind(), "member_expression" | "subscript_expression") {
        node = node.child_by_field_name("object")?;
    }
    (node.kind() == "identifier").then(|| text(node, source))
}

enum CommonJsTarget {
    Whole,
    Named(String),
    ExportsNamed(String),
}

/// D4: `module.exports`, `module.exports.n` and `exports.n` assignment targets.
fn commonjs_target(left: Node, source: &[u8]) -> Option<CommonJsTarget> {
    if left.kind() != "member_expression" {
        return None;
    }
    let object = left.child_by_field_name("object")?;
    let property = left.child_by_field_name("property")?;
    if property.kind() != "property_identifier" {
        return None;
    }
    let name = text(property, source);
    match object.kind() {
        "identifier" if text(object, source) == "module" && name == "exports" => {
            Some(CommonJsTarget::Whole)
        }
        "identifier" if text(object, source) == "exports" => {
            Some(CommonJsTarget::ExportsNamed(name))
        }
        "member_expression" => matches!(commonjs_target(object, source)?, CommonJsTarget::Whole)
            .then_some(CommonJsTarget::Named(name)),
        _ => None,
    }
}

/// `void 0`, `undefined`: the name is announced, not exported yet.
fn placeholder(node: Node, source: &[u8]) -> bool {
    matches!(node.kind(), "undefined") || matches!(node.kind(), "identifier" | "unary_expression") && matches!(text(node, source).as_str(), "undefined" | "void 0")
}

/// D4: every write to `module`/`exports` outside the recognised top-level statements, and
/// `Object.assign`/`Object.defineProperty(ies)` on them, make the exports unprovable.
fn unprovable_commonjs_write(root: Node, source: &[u8]) -> bool {
    fn writes(node: Node, source: &[u8], top: Option<Node>) -> bool {
        let is_top = top.is_some_and(|t| t.id() == node.id());
        if matches!(node.kind(), "assignment_expression" | "augmented_assignment_expression") {
            if let Some(left) = node.child_by_field_name("left") {
                let root = member_root(left, source);
                if matches!(root.as_deref(), Some("module" | "exports")) {
                    let recognised = is_top
                        && node.kind() == "assignment_expression"
                        && commonjs_target(left, source).is_some();
                    if !recognised {
                        return true;
                    }
                }
            }
        }
        if node.kind() == "update_expression"
            && node
                .child_by_field_name("argument")
                .and_then(|a| member_root(a, source))
                .is_some_and(|r| r == "module" || r == "exports")
        {
            return true;
        }
        if node.kind() == "call_expression" {
            if let Some(callee) = node.child_by_field_name("function") {
                let name = text(callee, source);
                // `Object.defineProperty(exports, "__esModule", …)` marks the module
                let marks = || node.child_by_field_name("arguments").and_then(|a| a.named_child(1)).is_some_and(|k| text(k, source).trim_matches(['\'', '"']) == "__esModule");
                if matches!(name.as_str(), "Object.assign" | "Object.defineProperty" | "Object.defineProperties")
                    && !(name == "Object.defineProperty" && marks())
                    && node
                        .child_by_field_name("arguments")
                        .and_then(|a| children(a).into_iter().find(|n| n.kind() != "comment"))
                        .and_then(|first| member_root(first, source))
                        .is_some_and(|r| r == "module" || r == "exports")
                {
                    return true;
                }
            }
        }
        // `exports.a = exports.b = f` writes both
        let top = if is_top && node.kind() == "assignment_expression" { node.child_by_field_name("right") } else { top };
        let found = children(node).into_iter().any(|child| writes(child, source, top));
        found
    }
    children(root).into_iter().any(|statement| {
        let top = (statement.kind() == "expression_statement")
            .then(|| statement.named_child(0))
            .flatten();
        writes(statement, source, top)
    })
}

impl ModuleBindings {
    pub(crate) fn imported_value(&self, local: &str, imported: &str, module: &str) -> bool {
        self.imports.iter().any(|i| {
            !i.type_only && i.local == local && i.imported == imported && i.source == module
        })
    }
    pub(crate) fn imported_receiver(&self, root: &str) -> bool {
        self.imports
            .iter()
            .any(|i| i.local == root && (i.source.starts_with('.') || i.source.starts_with('/')))
    }
    fn add_target(&mut self, local: String, node: Node, class: bool) {
        let r = SourceRange::declaration(node);
        self.locals.entry(local).or_default().push(Target {
            start: r.start,
            end: r.end,
            class,
        });
    }
    fn collect_value(&mut self, local: &str, node: Node, source: &[u8]) {
        let node = value(node);
        match node.kind() {
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function" => {
                if node.child_by_field_name("body").is_some() {
                    self.add_target(local.to_owned(), node, false);
                }
            }
            "class_declaration" | "abstract_class_declaration" | "class" => {
                self.add_target(local.to_owned(), node, true);
                if let Some(body) = node.child_by_field_name("body") {
                    for member in children(body) {
                        if member.kind() == "method_definition" && keyword(member, "static") {
                            self.collect_method(local, member, source);
                        }
                        // `static name = (…) => …` is the value `C.name`
                        if member.kind() == "public_field_definition" && keyword(member, "static") {
                            if let (Some(key), Some(v)) = (
                                member.child_by_field_name("name").filter(|k| k.kind() == "property_identifier"),
                                member.child_by_field_name("value"),
                            ) {
                                if !keyword(member, "private") && !keyword(member, "protected") {
                                    self.collect_value(&format!("{local}.{}", text(key, source)), v, source);
                                }
                            }
                        }
                    }
                }
            }
            // the exported members of `namespace N { … }` are `N.member`
            "internal_module" | "module" => {
                let Some(body) = node.child_by_field_name("body") else { return };
                for statement in children(body) {
                    if statement.kind() != "export_statement" || keyword(statement, "default") {
                        continue;
                    }
                    let Some(declaration) = statement.child_by_field_name("declaration") else { continue };
                    match declaration.kind() {
                        "lexical_declaration" | "variable_declaration" => {
                            if !keyword(declaration, "const") {
                                continue;
                            }
                            for variable in children(declaration).into_iter().filter(|n| n.kind() == "variable_declarator") {
                                if let (Some(identifier), Some(v)) = (
                                    variable.child_by_field_name("name").filter(|n| n.kind() == "identifier"),
                                    variable.child_by_field_name("value"),
                                ) {
                                    self.collect_value(&format!("{local}.{}", text(identifier, source)), v, source);
                                }
                            }
                        }
                        _ => {
                            if let Some(member) = name(declaration, "name", source) {
                                self.collect_value(&format!("{local}.{member}"), declaration, source);
                            }
                        }
                    }
                }
            }
            "object" => {
                let properties = children(node);
                // Spreads/computed keys/duplicates can replace a method without a body.
                let mut names = HashSet::new();
                for property in &properties {
                    if property.kind() == "comment" {
                        continue;
                    }
                    let Some(key) = property
                        .child_by_field_name("name")
                        .or_else(|| property.child_by_field_name("key"))
                    else {
                        return;
                    };
                    if !matches!(key.kind(), "property_identifier" | "identifier")
                        || !names.insert(text(key, source))
                    {
                        return;
                    }
                }
                for property in properties {
                    if property.kind() == "method_definition" {
                        self.collect_method(local, property, source);
                    }
                    if property.kind() == "pair" {
                        if let (Some(key), Some(v)) = (
                            name(property, "key", source),
                            property.child_by_field_name("value"),
                        ) {
                            self.collect_value(&format!("{local}.{key}"), v, source);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn collect_method(&mut self, prefix: &str, node: Node, source: &[u8]) {
        if keyword(node, "get")
            || keyword(node, "set")
            || keyword(node, "private")
            || keyword(node, "protected")
        {
            return;
        }
        let Some(key) = node.child_by_field_name("name") else {
            return;
        };
        if !matches!(key.kind(), "property_identifier" | "identifier")
            || node.child_by_field_name("body").is_none()
        {
            return;
        }
        self.add_target(format!("{prefix}.{}", text(key, source)), node, false);
    }
    fn declaration(&mut self, node: Node, source: &[u8]) -> Vec<String> {
        if matches!(node.kind(), "lexical_declaration" | "variable_declaration") {
            let immutable = keyword(node, "const");
            let mut names = Vec::new();
            for variable in children(node)
                .into_iter()
                .filter(|n| n.kind() == "variable_declarator")
            {
                if self.require_binding(variable, source) {
                    // an import binding, not a local value.
                    for import in require_imports(variable, source, None) {
                        names.push(import.local.clone());
                        self.imports.push(import);
                    }
                    continue;
                }
                if let Some(identifier) = variable
                    .child_by_field_name("name")
                    .filter(|n| n.kind() == "identifier")
                {
                    let local = text(identifier, source);
                    self.locals.entry(local.clone()).or_default();
                    if immutable {
                        if let Some(v) = variable.child_by_field_name("value") {
                            self.collect_value(&local, v, source);
                        }
                    }
                    names.push(local);
                }
            }
            names
        } else if node.kind() == "expression_statement" {
            // a top-level `namespace N { … }` is an expression statement in the grammar
            match node.named_child(0).filter(|n| n.kind() == "internal_module") {
                Some(module) => self.declaration(module, source),
                None => Vec::new(),
            }
        } else if let Some(local) = name(node, "name", source) {
            self.locals.entry(local.clone()).or_default();
            self.collect_value(&local, node, source);
            vec![local]
        } else {
            Vec::new()
        }
    }
    /// D4: a recognised top-level `module.exports`/`exports` assignment.
    fn commonjs_export(
        &mut self,
        statement: Node,
        source: &[u8],
        whole: &mut usize,
        detachable: &mut Vec<Export>,
    ) -> bool {
        let Some(assignment) = statement
            .named_child(0)
            .filter(|n| statement.kind() == "expression_statement" && n.kind() == "assignment_expression")
        else {
            return false;
        };
        let mut targets = Vec::new();
        let mut assignment = assignment;
        // `exports.a = exports.b = f` exports each name
        let right = loop {
            let (Some(left), Some(right)) = (
                assignment.child_by_field_name("left"),
                assignment.child_by_field_name("right"),
            ) else {
                return false;
            };
            let Some(target) = commonjs_target(left, source) else {
                return false;
            };
            targets.push(target);
            if right.kind() != "assignment_expression" {
                break right;
            }
            assignment = right;
        };
        if !placeholder(right, source) {
            for target in targets {
                self.commonjs_target_export(target, right, source, whole, detachable);
            }
        }
        true
    }
    fn commonjs_target_export(&mut self, target: CommonJsTarget, right: Node, source: &[u8], whole: &mut usize, detachable: &mut Vec<Export>) {
        match target {
            CommonJsTarget::Whole => {
                *whole += 1;
                let right = value(right);
                if right.kind() == "object" {
                    for property in children(right).into_iter().filter(|n| n.kind() != "comment") {
                        match property.kind() {
                            "shorthand_property_identifier" => {
                                let name = text(property, source);
                                self.exports.push(Export { exported: name.clone(), local: name, source: None, type_only: false });
                            }
                            "pair" => {
                                let key = property.child_by_field_name("key");
                                let Some(key) = key.filter(|k| matches!(k.kind(), "property_identifier" | "string")) else {
                                    self.commonjs_opaque = true;
                                    continue;
                                };
                                let key = text(key, source).trim_matches(['\'', '"']).to_owned();
                                if let Some(v) = property.child_by_field_name("value") {
                                    let export = self.commonjs_value(&key, v, source);
                                    self.exports.push(export);
                                }
                            }
                            "method_definition"
                                if !keyword(property, "get")
                                    && !keyword(property, "set")
                                    && property
                                        .child_by_field_name("name")
                                        .is_some_and(|k| k.kind() == "property_identifier") =>
                            {
                                let key = name(property, "name", source).unwrap();
                                let local = format!("@cjs:{key}");
                                self.locals.entry(local.clone()).or_default();
                                if property.child_by_field_name("body").is_some() {
                                    self.add_target(local.clone(), property, false);
                                }
                                self.exports.push(Export { exported: key, local, source: None, type_only: false });
                            }
                            // Spread, computed keys and accessors replace values unprovably.
                            _ => self.commonjs_opaque = true,
                        }
                    }
                } else {
                    let export = self.commonjs_value("=", right, source);
                    self.exports.push(export);
                }
            }
            CommonJsTarget::Named(name) => {
                let export = self.commonjs_value(&name, right, source);
                self.exports.push(export);
            }
            CommonJsTarget::ExportsNamed(name) => {
                let export = self.commonjs_value(&name, right, source);
                detachable.push(export);
            }
        }
    }
    /// D4: an exported value is a local identifier, a function/class, or opaque.
    fn commonjs_value(&mut self, exported: &str, node: Node, source: &[u8]) -> Export {
        let node = value(node);
        let local = if node.kind() == "identifier" {
            text(node, source)
        } else {
            let local = format!("@cjs:{exported}");
            self.locals.entry(local.clone()).or_default();
            self.collect_value(&local, node, source);
            local
        };
        Export { exported: exported.to_owned(), local, source: None, type_only: false }
    }
    /// a require declarator that is an import (a `const`, or a `var`/`let` never
    /// written again) of a CommonJS file.
    pub(crate) fn require_binding(&self, declarator: Node, source: &[u8]) -> bool {
        self.commonjs
            && (immutable_require_binding(declarator, source)
                || (declarator.kind() == "variable_declarator" && self.let_requires.contains(&declarator.start_byte())))
    }
    pub(crate) fn extract(root: Node, source: &[u8], commonjs_allowed: bool) -> Self {
        let mut result = Self::default();
        // ESM syntax or local module globals rule CommonJS out.
        result.commonjs = commonjs_allowed
            && !children(root)
                .iter()
                .any(|n| matches!(n.kind(), "import_statement" | "export_statement"))
            && !declares_top_level(root, source, &["require", "module", "exports"]);
        if result.commonjs {
            result.let_requires = let_require_declarators(root, source);
        }
        let (mut whole, mut detachable) = (0usize, Vec::new());
        for node in children(root) {
            if result.commonjs && result.commonjs_export(node, source, &mut whole, &mut detachable) {
                continue;
            }
            match node.kind() {
                "import_statement" => {
                    let Some(module) = name(node, "source", source) else {
                        continue;
                    };
                    let type_only = keyword(node, "type");
                    for clause in children(node)
                        .into_iter()
                        .filter(|n| n.kind() == "import_clause")
                    {
                        for item in children(clause) {
                            match item.kind() {
                                "identifier" => result.imports.push(Import {
                                    local: text(item, source),
                                    imported: "default".into(),
                                    source: module.clone(),
                                    type_only,
                                    commonjs: false,
                                    scope: None,
                                }),
                                "namespace_import" => {
                                    if let Some(local) = children(item)
                                        .into_iter()
                                        .find(|n| n.kind() == "identifier")
                                    {
                                        result.imports.push(Import {
                                            local: text(local, source),
                                            imported: "*".into(),
                                            source: module.clone(),
                                            type_only,
                                            commonjs: false,
                                        scope: None,
                                        });
                                    }
                                }
                                "named_imports" => {
                                    for spec in children(item)
                                        .into_iter()
                                        .filter(|n| n.kind() == "import_specifier")
                                    {
                                        if let Some(imported) = name(spec, "name", source) {
                                            result.imports.push(Import {
                                                local: name(spec, "alias", source)
                                                    .unwrap_or_else(|| imported.clone()),
                                                imported,
                                                source: module.clone(),
                                                type_only: type_only || keyword(spec, "type"),
                                                commonjs: false,
                                            scope: None,
                                            });
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                "export_statement" => {
                    let module = name(node, "source", source);
                    let type_only = keyword(node, "type");
                    if keyword(node, "default") {
                        if let Some(declaration) = node
                            .child_by_field_name("declaration")
                            .or_else(|| node.child_by_field_name("value"))
                        {
                            let v = value(declaration);
                            let local = if v.kind() == "identifier" {
                                text(v, source)
                            } else {
                                name(v, "name", source)
                                    .unwrap_or_else(|| format!("@default:{}", v.start_byte()))
                            };
                            result.locals.entry(local.clone()).or_default();
                            result.collect_value(&local, v, source);
                            result.exports.push(Export {
                                exported: "default".into(),
                                local,
                                source: None,
                                type_only,
                            });
                        }
                    } else if let Some(declaration) = node.child_by_field_name("declaration") {
                        for local in result.declaration(declaration, source) {
                            result.exports.push(Export {
                                exported: local.clone(),
                                local,
                                source: None,
                                type_only,
                            });
                        }
                    } else {
                        let mut explicit = false;
                        for item in children(node) {
                            if item.kind() == "export_clause" {
                                explicit = true;
                                for spec in children(item)
                                    .into_iter()
                                    .filter(|n| n.kind() == "export_specifier")
                                {
                                    if let Some(local) = name(spec, "name", source) {
                                        result.exports.push(Export {
                                            exported: name(spec, "alias", source)
                                                .unwrap_or_else(|| local.clone()),
                                            local,
                                            source: module.clone(),
                                            type_only: type_only || keyword(spec, "type"),
                                        });
                                    }
                                }
                            }
                            if item.kind() == "namespace_export" {
                                explicit = true;
                                if let Some(id) = children(item)
                                    .into_iter()
                                    .find(|n| matches!(n.kind(), "identifier" | "string"))
                                {
                                    result.exports.push(Export {
                                        exported: text(id, source)
                                            .trim_matches(['\'', '"'])
                                            .to_owned(),
                                        local: "*".into(),
                                        source: module.clone(),
                                        type_only,
                                    });
                                }
                            }
                        }
                        if !explicit && module.is_some() && keyword(node, "*") {
                            result.exports.push(Export {
                                exported: "*".into(),
                                local: "*".into(),
                                source: module,
                                type_only,
                            });
                        }
                    }
                }
                _ => {
                    result.declaration(node, source);
                }
            }
        }
        if result.commonjs {
            // D3b: function/block-scoped const require bindings, valid in their block scope.
            fn nested(node: Node, source: &[u8], imports: &mut Vec<Import>, lets: &[usize]) {
                if node.kind() == "lexical_declaration"
                    && node.parent().is_some_and(|p| p.kind() != "program")
                {
                    for variable in children(node).into_iter().filter(|n| n.kind() == "variable_declarator") {
                        // a nested `let` never written again, like `const`
                        if immutable_require_binding(variable, source) || lets.contains(&variable.start_byte()) {
                            let r = crate::evidence::binding_scope(variable, false);
                            imports.extend(require_imports(variable, source, Some([r.start, r.end])));
                        }
                    }
                }
                for child in children(node) {
                    nested(child, source, imports, lets);
                }
            }
            let lets = result.let_requires.clone();
            nested(root, source, &mut result.imports, &lets);
            // `exports.n` is detached once `module.exports` is replaced.
            if whole == 0 {
                result.exports.extend(detachable);
            }
            result.commonjs_opaque |= whole > 1 || unprovable_commonjs_write(root, source);
        }
        result
    }
}

/// Authoritative value-call lookup for TS/JS files with original module evidence.
/// Names and ranges are indexed once. Queries never scan the graph or filesystem.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Resolution {
    Node(NodeId),
    Opaque(String),
}

/// How a module specifier is used.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ModuleUse {
    /// `import`, `export … from`, `import()`
    Import,
    /// `require()`
    Require,
    Type,
}

pub struct ModuleBindingIndex {
    modules: HashMap<String, ModuleBindings>,
    targets: HashMap<(String, usize, usize, bool), HashSet<NodeId>>,
    /// class/interface declarations by (path, name).
    types: HashMap<(String, String), HashSet<NodeId>>,
    cache: HashMap<(String, String), HashSet<Resolution>>,
    /// package specifiers of the repository.
    packages: crate::package_resolution::Packages,
}
impl ModuleBindingIndex {
    pub fn new(graph: &CodeGraph) -> Self {
        let mut modules = HashMap::new();
        let mut targets: HashMap<_, HashSet<_>> = HashMap::new();
        let mut types: HashMap<_, HashSet<_>> = HashMap::new();
        let mut files = Vec::new();
        for (id, node) in graph.iter_nodes() {
            let Some(path) = node.properties.get_string("path") else {
                continue;
            };
            if node.node_type == NodeType::CodeFile {
                files.push(path.to_owned());
            }
            if matches!(node.node_type, NodeType::Class | NodeType::Interface) {
                if let Some(name) = node.properties.get_string("name") {
                    types.entry((path.to_owned(), name.to_owned())).or_default().insert(id);
                }
            }
            if node.node_type == NodeType::CodeFile {
                if let Some(raw) = node.properties.get_string("typescript_module_bindings") {
                    if let Ok(module) = serde_json::from_str(raw) {
                        modules.insert(path.to_owned(), module);
                    }
                }
            } else if matches!(node.node_type, NodeType::Function | NodeType::Class) {
                if let (Some(start), Some(end)) = (
                    node.properties.get_int("declaration_start_byte"),
                    node.properties.get_int("declaration_end_byte"),
                ) {
                    targets
                        .entry((
                            path.to_owned(),
                            start as usize,
                            end as usize,
                            node.node_type == NodeType::Class,
                        ))
                        .or_default()
                        .insert(id);
                }
            }
        }
        // read only when there are TS/JS modules
        let packages = if modules.is_empty() {
            crate::package_resolution::Packages::default()
        } else {
            crate::package_resolution::Packages::read(files.iter().map(String::as_str), modules.keys().map(String::as_str))
        };
        Self {
            modules,
            targets,
            types,
            cache: HashMap::new(),
            packages,
        }
    }
    /// the module of a package specifier of the repository, never an ambiguous one.
    fn package_path(&self, from: &str, source: &str, kind: crate::package_resolution::Kind) -> Option<String> {
        self.packages.resolve(from, source, kind, &|p| self.modules.contains_key(p))
    }
    pub fn has_module(&self, path: &str) -> bool {
        self.modules.contains_key(path)
    }
    /// the repository file a module specifier written in `from` names. A package
    /// may give `import` and `require` different files: one never stands for the other.
    pub fn file_of(&self, from: &str, source: &str, usage: ModuleUse) -> Option<String> {
        let value = match usage {
            ModuleUse::Import => self.module_path(from, source),
            // the types of a package are looked for as an `import` does
            ModuleUse::Require if crate::package_resolution::is_named(source) => return self.commonjs_module_path(from, source),
            ModuleUse::Require => self.commonjs_module_path(from, source),
            ModuleUse::Type => None,
        };
        value.or_else(|| self.type_module_path(from, source))
    }
    /// the file of the repository package a specifier names that alone declares the class or interface
    /// `name` at its top level or, without one, that alone exports a value of that name declared there.
    pub fn package_member(&self, from: &str, source: &str, name: &str) -> Option<String> {
        if !crate::package_resolution::is_package_specifier(source) {
            return None;
        }
        let declares = |path: &String| self.modules.get(path).is_some_and(|m| m.locals.contains_key(name));
        let mut all: Vec<&String> = self.types.keys().filter(|(path, n)| n == name && declares(path)).map(|(path, _)| path).collect();
        if all.is_empty() {
            all = self.modules.iter().filter(|(_, m)| m.locals.contains_key(name) && m.exports.iter().any(|e| e.source.is_none() && e.exported == name && e.local == name))
                .map(|(path, _)| path).collect();
        }
        if all.is_empty() {
            return None;
        }
        let one = |dir: &Path| match all.iter().filter(|p| Path::new(p).starts_with(dir)).collect::<Vec<_>>()[..] {
            [one] => Some((*one).clone()),
            _ => None,
        };
        if let Some((dir, _)) = self.packages.directory(source) {
            return one(dir);
        }
        // an installed copy that is indexed too: the nearest `node_modules` above the importer has it
        let package: PathBuf = source.split('/').take(if source.starts_with('@') { 2 } else { 1 }).collect();
        Path::new(from).ancestors().skip(1).map(|above| above.join("node_modules").join(&package))
            .find(|dir| self.modules.keys().any(|m| Path::new(m).starts_with(dir))).and_then(|dir| one(&dir))
    }
    /// the index of the sources of the repository package a specifier names without a subpath, when its
    /// manifest leads to built files only.
    pub fn package_index(&self, source: &str) -> Option<String> {
        let (dir, true) = self.packages.directory(source)? else { return None };
        if source.split('/').count() > if source.starts_with('@') { 2 } else { 1 } {
            return None;
        }
        ["src/index.ts", "src/index.tsx", "index.ts", "src/index.js"].iter().map(|f| dir.join(f).to_string_lossy().into_owned()).find(|p| self.modules.contains_key(p))
    }
    /// the specifier names a module that is certainly not in the repository.
    pub fn is_outside(&self, from: &str, source: &str) -> bool {
        self.packages.outside(from, source)
    }
    fn module_path(&self, from: &str, source: &str) -> Option<String> {
        if crate::package_resolution::is_named(source) {
            return self.package_path(from, source, crate::package_resolution::Kind::Import);
        }
        let resolved = crate::mapper::resolve_import_path(Path::new(from), source)?;
        let path = resolved.to_str()?;
        let mut candidates = Vec::new();
        if let Some(stem) = path.strip_suffix(".js") {
            candidates.extend([format!("{stem}.ts"), format!("{stem}.tsx"), path.to_owned()]);
        } else if let Some(stem) = path.strip_suffix(".mjs") {
            candidates.extend([format!("{stem}.mts"), path.to_owned()]);
        } else if let Some(stem) = path.strip_suffix(".cjs") {
            candidates.extend([format!("{stem}.cts"), path.to_owned()]);
        } else {
            candidates.push(path.to_owned());
            if ![".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"]
                .iter()
                .any(|suffix| path.ends_with(*suffix))
            {
                for suffix in [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"] {
                    candidates.push(format!("{path}{suffix}"));
                }
                for suffix in [".ts", ".tsx", ".js", ".mjs", ".cjs"] {
                    candidates.push(format!("{path}/index{suffix}"));
                }
            }
        }
        candidates
            .into_iter()
            .find(|p| self.modules.contains_key(p))
    }
    /// Node `require` order from JavaScript callers (exact, `.js`,
    /// `/index.js`); TypeScript callers keep the TypeScript order.
    fn commonjs_module_path(&self, from: &str, source: &str) -> Option<String> {
        if crate::package_resolution::is_named(source) {
            return self.package_path(from, source, crate::package_resolution::Kind::Require);
        }
        if ![".js", ".jsx", ".cjs"].iter().any(|suffix| from.ends_with(*suffix)) {
            return self.module_path(from, source);
        }
        let resolved = crate::mapper::resolve_import_path(Path::new(from), source)?;
        let path = resolved.to_str()?;
        [path.to_owned(), format!("{path}.js"), format!("{path}/index.js")]
            .into_iter()
            .find(|p| self.modules.contains_key(p))
    }
    /// D6: the value of `module.exports` (or an ESM namespace) followed by `suffix`.
    fn whole_value(
        &self,
        path: &str,
        suffix: &str,
        seen: &mut HashSet<(String, String, String)>,
    ) -> HashSet<Resolution> {
        let Some(module) = self.modules.get(path) else {
            return HashSet::new();
        };
        if module.commonjs && module.exports.iter().any(|e| e.exported == "=") {
            return self.export_value(path, "=", suffix, seen);
        }
        let Some(member) = suffix.strip_prefix('.') else {
            return HashSet::new();
        };
        let (head, tail) = member
            .split_once('.')
            .map(|(a, b)| (a, format!(".{b}")))
            .unwrap_or((member, String::new()));
        self.export_value(path, head, &tail, seen)
    }
    /// TypeScript's type-side order: declarations before JavaScript implementations.
    fn type_module_path(&self, from: &str, source: &str) -> Option<String> {
        if crate::package_resolution::is_named(source) {
            return self.package_path(from, source, crate::package_resolution::Kind::Type);
        }
        let resolved = crate::mapper::resolve_import_path(Path::new(from), source)?;
        let path = resolved.to_str()?;
        let mut candidates = Vec::new();
        if let Some(stem) = path.strip_suffix(".js") {
            candidates.extend([format!("{stem}.ts"), format!("{stem}.tsx"), format!("{stem}.d.ts"), path.to_owned()]);
        } else if let Some(stem) = path.strip_suffix(".mjs") {
            candidates.extend([format!("{stem}.mts"), format!("{stem}.d.mts"), path.to_owned()]);
        } else if let Some(stem) = path.strip_suffix(".cjs") {
            candidates.extend([format!("{stem}.cts"), format!("{stem}.d.cts"), path.to_owned()]);
        } else {
            return self.module_path(from, source).or_else(|| {
                [format!("{path}.d.ts"), format!("{path}/index.d.ts")].into_iter().find(|p| self.modules.contains_key(p))
            });
        }
        candidates.into_iter().find(|p| self.modules.contains_key(p))
    }
    fn import_value(
        &self,
        path: &str,
        import: &Import,
        suffix: &str,
        seen: &mut HashSet<(String, String, String)>,
    ) -> HashSet<Resolution> {
        if import.type_only {
            return HashSet::new();
        }
        let module = if import.commonjs {
            self.commonjs_module_path(path, &import.source)
        } else {
            self.module_path(path, &import.source)
        };
        let Some(module) = module else {
            return HashSet::from([Resolution::Opaque(format!(
                "{path}:{}:{}{suffix}",
                import.source, import.imported
            ))]);
        };
        if import.imported == "=" {
            return self.whole_value(&module, suffix, seen);
        }
        if import.imported == "*" {
            let Some(member) = suffix.strip_prefix('.') else {
                return HashSet::new();
            };
            let (head, tail) = member
                .split_once('.')
                .map(|(a, b)| (a, format!(".{b}")))
                .unwrap_or((member, String::new()));
            self.export_value(&module, head, &tail, seen)
        } else {
            self.export_value(&module, &import.imported, suffix, seen)
        }
    }
    fn local_value(
        &self,
        path: &str,
        local: &str,
        suffix: &str,
        seen: &mut HashSet<(String, String, String)>,
    ) -> HashSet<Resolution> {
        let mut result = HashSet::new();
        let Some(module) = self.modules.get(path) else {
            return result;
        };
        if let Some(targets) = module.locals.get(&format!("{local}{suffix}")) {
            for target in targets {
                if let Some(ids) =
                    self.targets
                        .get(&(path.to_owned(), target.start, target.end, target.class))
                {
                    result.extend(ids.iter().copied().map(Resolution::Node));
                }
            }
            if result.is_empty() {
                result.insert(Resolution::Opaque(format!("{path}:{local}{suffix}")));
            }
        } else if module.locals.contains_key(local) {
            result.insert(Resolution::Opaque(format!("{path}:{local}{suffix}")));
        } else {
            for import in module.imports.iter().filter(|i| i.local == local && i.scope.is_none()) {
                result.extend(self.import_value(path, import, suffix, seen));
            }
        }
        result
    }
    fn export_value(
        &self,
        path: &str,
        exported: &str,
        suffix: &str,
        seen: &mut HashSet<(String, String, String)>,
    ) -> HashSet<Resolution> {
        let key = (path.to_owned(), exported.to_owned(), suffix.to_owned());
        if !seen.insert(key.clone()) {
            return HashSet::new();
        }
        let mut result = HashSet::new();
        if let Some(module) = self.modules.get(path) {
            if module.commonjs && module.commonjs_opaque {
                seen.remove(&key);
                return HashSet::from([Resolution::Opaque(format!("{path}:commonjs:{exported}{suffix}"))]);
            }
            let explicit: Vec<_> = module
                .exports
                .iter()
                .filter(|e| e.exported == exported)
                .collect();
            let whole = module.commonjs && module.exports.iter().any(|e| e.exported == "=");
            if explicit.is_empty() && module.commonjs && (exported == "default" || whole) && exported != "=" {
                // D6: ESM default of CommonJS, and members of an exported value.
                let value = if exported == "default" {
                    self.whole_value(path, suffix, seen)
                } else {
                    self.export_value(path, "=", &format!(".{exported}{suffix}"), seen)
                };
                seen.remove(&key);
                return value;
            }
            if !explicit.is_empty() {
                for export in explicit.into_iter().filter(|e| !e.type_only) {
                    if let Some(source) = &export.source {
                        let import = Import {
                            local: String::new(),
                            imported: export.local.clone(),
                            source: source.clone(),
                            type_only: false,
                            commonjs: false,
                            scope: None,
                        };
                        result.extend(self.import_value(path, &import, suffix, seen));
                    } else {
                        result.extend(self.local_value(path, &export.local, suffix, seen));
                    }
                }
            } else if exported != "default" {
                for export in module
                    .exports
                    .iter()
                    .filter(|e| e.exported == "*" && !e.type_only)
                {
                    if let Some(target) = export
                        .source
                        .as_deref()
                        .and_then(|s| self.module_path(path, s))
                    {
                        result.extend(self.export_value(&target, exported, suffix, seen));
                    } else {
                        result.insert(Resolution::Opaque(format!(
                            "{path}:{}:{exported}{suffix}",
                            export.source.as_deref().unwrap_or("")
                        )));
                    }
                }
            }
        }
        seen.remove(&key);
        result
    }
    /// a type name proven by original imports and (type) exports.
    /// A same-named declaration of the referrer file (alias, enum, value) wins.
    pub fn resolve_type(&self, path: &str, name: &str) -> Option<NodeId> {
        let module = self.modules.get(path)?;
        if module.locals.contains_key(name) {
            return None;
        }
        let mut targets = HashSet::new();
        for import in module.imports.iter().filter(|i| i.local == name && i.scope.is_none()) {
            targets.extend(self.import_type(path, import, &mut HashSet::new()));
        }
        match targets.iter().collect::<Vec<_>>().as_slice() {
            [Resolution::Node(id)] => Some(*id),
            _ => None,
        }
    }
    /// `ns.Name` where `ns` is the file's one ES namespace import (`import * as ns`)
    /// of a repository module and no local binding: `Name` as that module (type) exports it, unique only.
    pub fn resolve_namespace_type(&self, path: &str, qualified: &str) -> Option<NodeId> {
        let (head, name) = qualified.split_once('.')?;
        let module = self.modules.get(path)?;
        if name.contains('.') || module.locals.contains_key(head) {
            return None;
        }
        let imports: Vec<_> = module.imports.iter().filter(|i| i.local == head && i.scope.is_none()).collect();
        let [import] = imports.as_slice() else { return None };
        if import.imported != "*" || import.commonjs {
            return None;
        }
        let target = self.type_module_path(path, &import.source)?;
        match self.export_type(&target, name, &mut HashSet::new()).iter().collect::<Vec<_>>().as_slice() {
            [Resolution::Node(id)] => Some(*id),
            _ => None,
        }
    }
    fn import_type(
        &self,
        path: &str,
        import: &Import,
        seen: &mut HashSet<(String, String, String)>,
    ) -> HashSet<Resolution> {
        match self.type_module_path(path, &import.source) {
            // A namespace binding is not itself a type.
            Some(_) if import.imported == "*" => HashSet::new(),
            Some(module) => self.export_type(&module, &import.imported, seen),
            None => HashSet::from([Resolution::Opaque(format!("{path}:{}:{}", import.source, import.imported))]),
        }
    }
    fn export_type(
        &self,
        path: &str,
        exported: &str,
        seen: &mut HashSet<(String, String, String)>,
    ) -> HashSet<Resolution> {
        let key = (path.to_owned(), exported.to_owned(), "type".to_owned());
        if !seen.insert(key.clone()) {
            return HashSet::new();
        }
        let mut result = HashSet::new();
        if let Some(module) = self.modules.get(path) {
            let explicit: Vec<_> = module.exports.iter().filter(|e| e.exported == exported).collect();
            if !explicit.is_empty() {
                for export in explicit {
                    match &export.source {
                        Some(_) if export.local == "*" => {}
                        Some(source) => {
                            let import = Import { local: String::new(), imported: export.local.clone(), source: source.clone(), type_only: true, commonjs: false, scope: None };
                            result.extend(self.import_type(path, &import, seen));
                        }
                        None => result.extend(self.local_type(path, &export.local, seen)),
                    }
                }
            } else if exported != "default" {
                for export in module.exports.iter().filter(|e| e.exported == "*") {
                    match export.source.as_deref().and_then(|s| self.type_module_path(path, s)) {
                        Some(target) => result.extend(self.export_type(&target, exported, seen)),
                        None => {
                            result.insert(Resolution::Opaque(format!("{path}:*:{exported}")));
                        }
                    }
                }
            }
        }
        seen.remove(&key);
        result
    }
    fn local_type(
        &self,
        path: &str,
        local: &str,
        seen: &mut HashSet<(String, String, String)>,
    ) -> HashSet<Resolution> {
        let Some(module) = self.modules.get(path) else {
            return HashSet::new();
        };
        if module.locals.contains_key(local) {
            match self.types.get(&(path.to_owned(), local.to_owned())) {
                Some(ids) if !ids.is_empty() => ids.iter().copied().map(Resolution::Node).collect(),
                _ => HashSet::from([Resolution::Opaque(format!("{path}:{local}"))]),
            }
        } else {
            let mut result = HashSet::new();
            for import in module.imports.iter().filter(|i| i.local == local && i.scope.is_none()) {
                result.extend(self.import_type(path, import, seen));
            }
            result
        }
    }
    /// the package specifier when every binding of the callee's first segment at
    /// `at` (innermost block scope first, as `resolve_at`) is a value import or `require` of a bare package specifier
    /// that no repository package answers (`var accepts = require('accepts')`): a call of an external binding.
    pub fn external_package(&self, path: &str, callee: &str, at: Option<usize>) -> Option<String> {
        let head = callee.split('.').next().unwrap_or(callee);
        let module = self.modules.get(path)?;
        let scope = module
            .imports
            .iter()
            .filter(|i| i.local == head)
            .filter_map(|i| i.scope)
            .filter(|[start, end]| at.is_some_and(|a| *start <= a && a < *end))
            .min_by_key(|[start, end]| (end - start, *start));
        let imports: Vec<&Import> = module.imports.iter().filter(|i| i.local == head && i.scope == scope).collect();
        let first = imports.first()?;
        let external = imports.iter().all(|i| {
            !i.type_only
                && i.source == first.source
                && crate::package_resolution::is_package_specifier(&i.source)
                && self.package_path(path, &i.source, crate::package_resolution::Kind::Import).is_none()
                && self.package_path(path, &i.source, crate::package_resolution::Kind::Require).is_none()
        });
        (external && module.locals.get(head).is_none()).then(|| first.source.clone())
    }
    /// the module and name of the module-level binding without a function or class value that
    /// `callee` denotes at `at` (own file, or through imports and exports, unique only).
    pub fn resolve_const_value(&mut self, path: &str, callee: &str, at: Option<usize>) -> Option<(String, String)> {
        let (head, suffix) = callee
            .split_once('.')
            .map(|(a, b)| (a, format!(".{b}")))
            .unwrap_or((callee, String::new()));
        let module = self.modules.get(path)?;
        let scope = module
            .imports
            .iter()
            .filter(|i| i.local == head)
            .filter_map(|i| i.scope)
            .filter(|[start, end]| at.is_some_and(|a| *start <= a && a < *end))
            .min_by_key(|[start, end]| (end - start, *start));
        let imports: Vec<Import> = module.imports.iter().filter(|i| i.local == head && i.scope == scope).cloned().collect();
        let mut targets = HashSet::new();
        if imports.is_empty() {
            if !suffix.is_empty() {
                return None;
            }
            targets.extend(self.local_value(path, head, "", &mut HashSet::new()));
        } else {
            for import in &imports {
                targets.extend(self.import_value(path, import, &suffix, &mut HashSet::new()));
            }
        }
        let targets: Vec<Resolution> = targets.into_iter().collect();
        let [Resolution::Opaque(opaque)] = &targets[..] else { return None };
        let (module, local) = opaque.rsplit_once(':')?;
        let ident = !local.is_empty() && local.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
        (ident && self.modules.get(module).is_some_and(|m| m.locals.get(local).is_some_and(|t| t.is_empty())))
            .then(|| (module.to_owned(), local.to_owned()))
    }
    pub fn resolve(&mut self, path: &str, callee: &str) -> Option<NodeId> {
        self.resolve_at(path, callee, None)
    }
    /// D3b: the binding of the innermost block scope containing the call
    /// site `at` wins; without one, top-level bindings apply.
    pub fn resolve_at(&mut self, path: &str, callee: &str, at: Option<usize>) -> Option<NodeId> {
        let (head, suffix) = callee
            .split_once('.')
            .map(|(a, b)| (a, format!(".{b}")))
            .unwrap_or((callee, String::new()));
        let scope = self.modules.get(path).and_then(|module| {
            module
                .imports
                .iter()
                .filter(|i| i.local == head)
                .filter_map(|i| i.scope)
                .filter(|[start, end]| at.is_some_and(|a| *start <= a && a < *end))
                .min_by_key(|[start, end]| (end - start, *start))
        });
        let key = (path.to_owned(), format!("{callee}@{scope:?}"));
        if !self.cache.contains_key(&key) {
            let mut targets = HashSet::new();
            if let Some(module) = self.modules.get(path) {
                for import in module.imports.iter().filter(|i| i.local == head && i.scope == scope) {
                    targets.extend(self.import_value(path, import, &suffix, &mut HashSet::new()));
                }
            }
            self.cache.insert(key.clone(), targets);
        }
        let targets = &self.cache[&key];
        if targets.len() != 1 {
            return None;
        }
        match targets.iter().next().unwrap() {
            Resolution::Node(id) => Some(*id),
            Resolution::Opaque(_) => None,
        }
    }
}

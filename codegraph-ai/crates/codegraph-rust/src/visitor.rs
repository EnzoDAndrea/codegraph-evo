// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Greatly extends the visitor: lexical scopes, annotations, type
//   aliases, use bindings, extern crates, receiver-chain and local-binding analysis, macro and macro_rules expansion,
//   and enum variant details.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST visitor for extracting Rust entities using tree-sitter
//!
//! This module implements a tree-sitter based visitor that walks the Rust AST
//! and extracts functions, structs, enums, traits, and their relationships.

use codegraph_parser_api::{
    truncate_body_prefix, CallRelation, ClassEntity, ComplexityBuilder, ComplexityMetrics, Field,
    FunctionEntity, ImplementationRelation, ImportRelation, InheritanceRelation, Parameter,
    ParserConfig, TraitEntity, TypeReference,
};
use tree_sitter::Node;

/// call sites that must never become resolved edges carry a
/// Rust-only annotation in `struct_type`/`field_name` (`rust_site`, reason).
pub(crate) const RUST_SITE: &str = "rust_site";
/// `ImplementationRelation.implementor` is `<scope>\u{1f}<Type>`.
pub(crate) const SCOPE_SEPARATOR: char = '\u{1f}';
/// the first syntax error of a file read in part
pub(crate) const PARTIAL_ATTRIBUTE: &str = "codegraph_partial=";
/// module attribute prefix of a `type` alias (`scope SCOPE_SEPARATOR name`).
pub(crate) const TYPE_ALIAS_ATTRIBUTE: &str = "codegraph_type_alias=";
/// module attribute carrying one inline module scope.
pub(crate) const INLINE_MODULE_ATTRIBUTE: &str = "codegraph_inline_module=";
/// a declaration without its own node so far (type alias, associated type, `extern` fn), as JSON.
pub(crate) const DECLARATION_ATTRIBUTE: &str = "codegraph_declaration=";
/// caller of the sites read in the token trees of item-level macro invocations (`rgtest!(…)` at
/// module scope); the mapper keeps them as unresolved `in_macro` sites of the file, never resolved.
pub(crate) const FILE_MACRO_CALLER: &str = "\u{1f}file_macro";
/// reason of the sites read in an item-level macro invocation.
pub(crate) const IN_MACRO: &str = "in_macro";
/// module attribute carrying the ordinal (in `calls`) of a site read in a macro token tree.
pub(crate) const MACRO_SITE_ATTRIBUTE: &str = "codegraph_macro_site=";
/// module attribute `ordinal SCOPE_SEPARATOR json` of the receiver chain of a method call site
/// (`T::assoc(…)` then methods, through one `let` binding), read by the cross-file resolver.
/// where the nodes of a receiver chain are read: their source bytes and, for a macro token
/// tree re-parsed from its own buffer, the macro invocation in the original tree.
#[derive(Clone, Copy)]
struct Mac<'s, 'a> {
    src: &'s [u8],
    anchor: Option<Node<'a>>,
}

pub(crate) const RECEIVER_CHAIN_ATTRIBUTE: &str = "codegraph_receiver_chain=";
/// module attribute (JSON) of an `impl Trait for Type` whose trait path is kept for the cross-file resolver.
pub(crate) const IMPL_TRAIT_ATTRIBUTE: &str = "codegraph_impl_trait_ref=";
/// module attribute `ordinal SCOPE_SEPARATOR json` of a site read in an item-level macro
/// invocation (`{macro, scope, args, arg, nested, bound, idents}`).
pub(crate) const ITEM_MACRO_SITE_ATTRIBUTE: &str = "codegraph_item_macro_site=";
/// module attribute (JSON) of an item-level macro invocation (`{name, line, scope}`).
pub(crate) const ITEM_MACRO_ATTRIBUTE: &str = "codegraph_item_macro=";

/// the item-level macro invocation being read.
#[derive(Clone, Default)]
struct ItemMacro {
    name: String,
    scope: String,
    /// arguments (top-level commas) when the token tree is an expression list
    args: Option<usize>,
    /// the arguments that are a single identifier
    idents: Vec<String>,
    /// argument of the sites being read (outer token tree only)
    arg: Option<usize>,
    /// macro invocations around the sites being read (1: the item-level one)
    depth: usize,
    /// names bound by patterns in the argument being read
    bound: std::collections::HashSet<String>,
    /// ordinal of the invocation in `item_macros`, byte ranges of its top-level tokens, and
    /// where the outer buffer's argument bytes start (buffer prefix length, source offset)
    ordinal: usize,
    tokens: Vec<(usize, usize)>,
    prefix: usize,
    args_start: usize,
}

/// Built-in macros whose arguments are not expressions (always opaque).
const OPAQUE_MACROS: &[&str] = &[
    "cfg", "env", "option_env", "include", "include_str", "include_bytes", "concat", "stringify",
    "line", "column", "file", "module_path", "compile_error", "concat_idents", "asm", "global_asm",
    "macro_rules",
];
/// Macros whose arguments after the first are patterns: only the first is analysed.
const PATTERN_MACROS: &[&str] = &["matches", "assert_matches", "debug_assert_matches"];
/// std/core/alloc macros that evaluate their (expression) arguments; call sites in
/// other macros stay unresolved (`macro_argument`): evaluation is not proven.
const EVALUATING_MACROS: &[&str] = &[
    "assert", "assert_eq", "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne",
    "dbg", "eprint", "eprintln", "format", "format_args", "panic", "print", "println", "todo",
    "unimplemented", "unreachable", "vec", "write", "writeln", "matches", "assert_matches",
    "debug_assert_matches", "try",
];

fn annotate(call: CallRelation, reason: &str) -> CallRelation {
    let mut call = call.indirect();
    call.struct_type = Some(RUST_SITE.to_string());
    call.field_name = Some(reason.to_string());
    call
}

fn impl_attributes(scope: String, impl_trait: Option<&str>) -> Vec<String> {
    let mut attributes = vec![format!("codegraph_scope={scope}")];
    if let Some(name) = impl_trait {
        attributes.push(format!("codegraph_impl_trait={name}"));
    }
    attributes
}

fn text(src: &[u8], node: Node) -> String {
    node.utf8_text(src).unwrap_or("").to_string()
}

/// Visitor that extracts entities and relationships from Rust AST
pub struct RustVisitor<'a> {
    pub source: &'a [u8],
    pub config: ParserConfig,
    pub functions: Vec<FunctionEntity>,
    pub classes: Vec<ClassEntity>,
    pub traits: Vec<TraitEntity>,
    pub imports: Vec<ImportRelation>,
    pub calls: Vec<CallRelation>,
    pub implementations: Vec<ImplementationRelation>,
    pub inheritance: Vec<InheritanceRelation>,
    pub type_references: Vec<TypeReference>,
    /// `type` aliases outside impl/trait bodies, as `scope SCOPE_SEPARATOR name`.
    pub type_aliases: Vec<String>,
    /// lexical scope (`lexical_scope` + name) of every inline `mod x { … }`, so the
    /// resolver can tell module segments of a scope from function segments (`super::`, paths, `use` visibility).
    pub inline_modules: Vec<String>,
    /// JSON of type aliases, associated types and `extern` fns (searchable, never resolution targets)
    pub declarations: Vec<String>,
    /// ordinals in `calls` of the sites read in a macro token tree.
    pub macro_sites: Vec<usize>,
    /// (ordinal in `calls`, JSON) receiver chains of method call sites.
    pub receiver_chains: Vec<(usize, String)>,
    /// JSON `{type, scope, trait, line}` of every `impl Trait for Type` with a plain implementor.
    pub impl_trait_refs: Vec<String>,
    /// (ordinal in `calls`, JSON) of the sites of item-level macro invocations.
    pub item_macro_sites: Vec<(usize, String)>,
    /// JSON of the item-level macro invocations.
    pub item_macros: Vec<String>,
    item_macro: Option<ItemMacro>,
    current_class: Option<String>,
    current_function: Option<String>,
    /// Type parameters of the impl/trait owning the methods being visited.
    owner_generics: Vec<String>,
}

impl<'a> RustVisitor<'a> {
    pub fn new(source: &'a [u8], config: ParserConfig) -> Self {
        Self {
            source,
            config,
            functions: Vec::new(),
            classes: Vec::new(),
            traits: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            implementations: Vec::new(),
            inheritance: Vec::new(),
            type_references: Vec::new(),
            type_aliases: Vec::new(),
            inline_modules: Vec::new(),
            declarations: Vec::new(),
            macro_sites: Vec::new(),
            receiver_chains: Vec::new(),
            impl_trait_refs: Vec::new(),
            item_macro_sites: Vec::new(),
            item_macros: Vec::new(),
            item_macro: None,
            current_class: None,
            current_function: None,
            owner_generics: Vec::new(),
        }
    }

    /// Get text from a node
    fn node_text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    fn lexical_scope(&self, node: Node) -> String {
        let mut parts = Vec::new();
        let mut parent = node.parent();
        while let Some(owner) = parent {
            if ["mod_item", "function_item"].contains(&owner.kind()) {
                if let Some(name) = owner.child_by_field_name("name") {
                    parts.push(self.node_text(name));
                }
            }
            parent = owner.parent();
        }
        parts.reverse();
        parts.join("::")
    }

    /// Main visitor entry point
    pub fn visit_node(&mut self, node: Node) {
        match node.kind() {
            "function_item" => {
                // Only visit top-level functions (not inside impl/trait blocks)
                if self.current_class.is_none() {
                    self.visit_function(node);
                    // Don't recurse — visit_function handles body for call extraction
                    return;
                }
            }
            "struct_item" => self.visit_struct(node),
            "enum_item" => self.visit_enum(node),
            "type_item" => self.visit_type_alias(node),
            "trait_item" => {
                self.visit_trait(node);
                // Don't recurse into trait body - methods already extracted
                return;
            }
            "impl_item" => {
                self.visit_impl(node);
                // Don't recurse into impl body - methods already extracted
                return;
            }
            "use_declaration" => self.visit_use(node),
            "extern_crate_declaration" => self.visit_extern_crate(node),
            "mod_item" => self.visit_mod(node),
            "call_expression" => self.visit_call_expression(node, self.source, 0, None, None),
            // an item-level macro invocation (`rgtest!(name, |dir, cmd| { … })`): its token tree is
            // re-read as expressions; the sites belong to the file, `in_macro`, never resolved.
            "macro_invocation" if self.current_function.is_none() => {
                // the invocation (for its References edge) and its sites' argument positions
                let path = node.child_by_field_name("macro").map(|m| self.node_text(m)).unwrap_or_default();
                let name = path.rsplit("::").next().unwrap_or("").to_owned();
                let scope = self.lexical_scope(node);
                // the top-level tokens of the invocation and the extents of `expr` fragments
                let (shape, tokens) = self.invocation_shape(node);
                let ordinal = self.item_macros.len();
                self.item_macros.push(serde_json::json!({"name": name, "path": path, "line": node.start_position().row + 1, "scope": scope, "shape": shape}).to_string());
                self.item_macro = Some(ItemMacro { name, scope, ordinal, tokens, ..Default::default() });
                self.current_function = Some(FILE_MACRO_CALLER.to_owned());
                self.visit_macro(node, self.source, 0, None, Some(IN_MACRO));
                self.current_function = None;
                self.item_macro = None;
                return;
            }
            // `macro_rules!` definitions (search-only declaration nodes)
            "macro_definition" => self.record_macro_rules(node),
            "union_item" => self.visit_struct(node),
            // `extern "C" { fn f(); }` declares foreign functions
            "foreign_mod_item" => {
                if let Some(list) = node.child_by_field_name("body") {
                    let mut cursor = list.walk();
                    for child in list.children(&mut cursor) {
                        if child.kind() == "function_signature_item" {
                            self.record_declaration(child, "foreign_fn", None);
                        }
                    }
                }
            }
            _ => {}
        }

        // Recursively visit children
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_node(child);
        }
    }

    /// Extract visibility from a visibility_modifier node
    fn extract_visibility(&self, node: Node) -> String {
        // Look for visibility_modifier child
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "visibility_modifier" {
                let text = self.node_text(child);
                if text.starts_with("pub(crate)") {
                    return "internal".to_string();
                } else if text.starts_with("pub(super)") {
                    return "protected".to_string();
                } else if text.starts_with("pub") {
                    return "public".to_string();
                }
            }
        }
        "private".to_string()
    }

    /// the outer attributes written before `node` (top to bottom), as written inside
    /// `#[...]`; `derive(A, B)` gives one use per derived name.
    fn outer_attributes(&self, node: Node) -> Vec<String> {
        let mut found = Vec::new();
        let mut current = node.prev_sibling();
        while let Some(prev) = current {
            match prev.kind() {
                "attribute_item" => found.push(prev),
                "line_comment" | "block_comment" => {}
                _ => break,
            }
            current = prev.prev_sibling();
        }
        found.reverse();
        let mut out = Vec::new();
        for item in found {
            let text = self.node_text(item);
            let inner = text.trim().trim_start_matches("#[").trim_end_matches(']').trim().to_owned();
            if let Some(list) = inner.strip_prefix("derive").map(str::trim_start).and_then(|r| r.strip_prefix('(')).and_then(|r| r.strip_suffix(')')) {
                out.extend(list.split(',').map(|d| d.split_whitespace().collect::<String>()).filter(|d| !d.is_empty()));
            } else {
                out.push(inner);
            }
        }
        out
    }

    fn with_annotations(&self, mut attributes: Vec<String>, node: Node, element: &str) -> Vec<String> {
        attributes.extend(self.outer_attributes(node).into_iter().map(|a| format!("codegraph_annotation={element}|{a}")));
        attributes
    }

    /// the attributes of a struct's named fields (`field:<name>`).
    fn with_field_annotations(&self, mut attributes: Vec<String>, node: Node) -> Vec<String> {
        let Some(body) = node.child_by_field_name("body") else { return attributes };
        let mut cursor = body.walk();
        for field in body.named_children(&mut cursor).filter(|c| c.kind() == "field_declaration") {
            let name = field.child_by_field_name("name").map(|n| self.node_text(n)).unwrap_or_default();
            for a in self.outer_attributes(field) {
                attributes.push(format!("codegraph_annotation=field:{name}|{a}"));
            }
        }
        attributes
    }

    /// Check if a function has the #[test] attribute
    fn has_test_attribute(&self, node: Node) -> bool {
        // First, check for attributes as previous siblings (e.g., #[test] before fn)
        let mut current = node;
        while let Some(prev) = current.prev_sibling() {
            if prev.kind() == "attribute_item" {
                let attr_text = self.node_text(prev);
                if attr_text.contains("test") {
                    return true;
                }
            } else {
                // Stop when we hit a non-attribute node
                break;
            }
            current = prev;
        }

        // Also check children (for inner attributes)
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "attribute_item" || child.kind() == "attribute" {
                let attr_text = self.node_text(child);
                if attr_text.contains("test") {
                    return true;
                }
            }
        }
        false
    }

    /// Check if function has async keyword
    fn is_async(&self, node: Node) -> bool {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "async" || self.node_text(child) == "async" {
                return true;
            }
        }
        false
    }

    /// Extract doc comments (/// or //!) from preceding nodes
    fn extract_doc_comment(&self, node: Node) -> Option<String> {
        let mut docs = Vec::new();
        let mut cursor = node.walk();

        for child in node.children(&mut cursor) {
            if child.kind() == "attribute_item" {
                let text = self.node_text(child);
                // Check for #[doc = "..."] style attributes
                if text.contains("doc") {
                    if let Some(start) = text.find('"') {
                        if let Some(end) = text.rfind('"') {
                            if start < end {
                                docs.push(text[start + 1..end].to_string());
                            }
                        }
                    }
                }
            } else if child.kind() == "line_comment" {
                let text = self.node_text(child);
                if let Some(rest) = text
                    .strip_prefix("///")
                    .or_else(|| text.strip_prefix("//!"))
                {
                    docs.push(rest.trim().to_string());
                }
            }
        }

        if docs.is_empty() {
            None
        } else {
            Some(docs.join("\n"))
        }
    }

    /// Extract parameters from a function's parameter list
    fn extract_parameters(&self, node: Node) -> Vec<Parameter> {
        let mut params = Vec::new();

        if let Some(params_node) = node.child_by_field_name("parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                match child.kind() {
                    "self_parameter" => {
                        params.push(Parameter {
                            name: "self".to_string(),
                            type_annotation: Some("Self".to_string()),
                            default_value: None,
                            is_variadic: false,
                        });
                    }
                    "parameter" => {
                        let name = child
                            .child_by_field_name("pattern")
                            .map(|n| self.node_text(n))
                            .unwrap_or_else(|| "unknown".to_string());

                        let type_annotation =
                            child.child_by_field_name("type").map(|n| self.node_text(n));

                        params.push(Parameter {
                            name,
                            type_annotation,
                            default_value: None,
                            is_variadic: false,
                        });
                    }
                    _ => {}
                }
            }
        }

        params
    }

    /// Extract return type from function signature
    fn extract_return_type(&self, node: Node) -> Option<String> {
        node.child_by_field_name("return_type").map(|n| {
            self.node_text(n)
                .trim_start_matches("->")
                .trim()
                .to_string()
        })
    }

    /// Extract the first line as signature
    fn extract_signature(&self, node: Node) -> String {
        self.node_text(node)
            .lines()
            .next()
            .unwrap_or("")
            .to_string()
    }

    /// Extract type parameters from generics
    fn extract_type_parameters(&self, node: Node) -> Vec<String> {
        let mut params = Vec::new();

        if let Some(type_params) = node.child_by_field_name("type_parameters") {
            let mut cursor = type_params.walk();
            for child in type_params.children(&mut cursor) {
                match child.kind() {
                    "type_identifier" => {
                        params.push(self.node_text(child));
                    }
                    "type_parameter" => {
                        // tree-sitter-rust 0.24+: type_parameter wraps the type_identifier
                        if let Some(name) = child.child_by_field_name("name") {
                            params.push(self.node_text(name));
                        }
                    }
                    "constrained_type_parameter" => {
                        // Get just the type name from T: Trait
                        if let Some(name) = child.child_by_field_name("left") {
                            params.push(self.node_text(name));
                        }
                    }
                    _ => {}
                }
            }
        }

        params
    }

    /// Visit a function declaration
    fn visit_function(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "anonymous".to_string());

        // Set current function context for call extraction
        let previous_function = self.current_function.clone();
        self.current_function = Some(name.clone());

        let visibility = self.extract_visibility(node);

        // Skip private functions if configured
        if self.config.skip_private && visibility == "private" {
            self.current_function = previous_function;
            return;
        }

        let is_test = self.has_test_attribute(node);

        // Skip test functions if configured
        if self.config.skip_tests && is_test {
            self.current_function = previous_function;
            return;
        }

        // Calculate complexity from function body
        let complexity = node
            .child_by_field_name("body")
            .map(|body| self.calculate_complexity(body));

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let func = FunctionEntity {
            name: name.clone(),
            signature: self.extract_signature(node),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_async: self.is_async(node),
            is_test,
            is_static: false,
            is_abstract: false,
            parameters: self.extract_parameters(node),
            return_type: self.extract_return_type(node),
            doc_comment: self.extract_doc_comment(node),
            attributes: self.with_annotations(vec![format!("codegraph_scope={}", self.lexical_scope(node))], node, if self.current_class.is_some() { "method" } else { "function" }),
            parent_class: self.current_class.clone(),
            complexity,
            body_prefix,
        };
        self.functions.push(func);

        // Extract type references from parameter and return type annotations
        self.extract_type_refs_from_function(&name, node);

        // Visit body for call extraction; items nested in a body never inherit
        // an impl/trait owner.
        if let Some(body) = node.child_by_field_name("body") {
            let previous_class = self.current_class.take();
            let previous_generics = std::mem::take(&mut self.owner_generics);
            self.visit_body_for_calls(body, self.source, 0, None, None);
            self.owner_generics = previous_generics;
            self.current_class = previous_class;
        }

        self.current_function = previous_function;
    }

    /// Visit a struct declaration
    fn visit_type_alias(&mut self, node: Node) {
        if let Some(name) = node.child_by_field_name("name") {
            let alias = format!("{}{SCOPE_SEPARATOR}{}", self.lexical_scope(node), self.node_text(name));
            self.type_aliases.push(alias);
        }
        self.record_declaration(node, "type_alias", None);
    }

    /// a type alias, an associated type (`owner` = trait or implementing type) or an `extern` fn.
    fn record_declaration(&mut self, node: Node, kind: &str, owner: Option<String>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        self.declarations.push(
            serde_json::json!({
                "kind": kind,
                "name": self.node_text(name),
                "scope": self.lexical_scope(node),
                "owner": owner,
                "lineStart": node.start_position().row + 1,
                "lineEnd": node.end_position().row + 1,
                "visibility": self.extract_visibility(node),
                // what a `type` alias names, and its parameters
                "target": node.child_by_field_name("type").map(|t| self.node_text(t)),
                "generics": node.child_by_field_name("type_parameters").map(|_| self.type_params(node)),
            })
            .to_string(),
        );
    }

    fn visit_struct(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Struct".to_string());

        let visibility = self.extract_visibility(node);

        // Skip private structs if configured
        if self.config.skip_private && visibility == "private" {
            return;
        }

        // Extract fields from field_declaration_list
        let mut fields = Vec::new();
        let line = node.start_position().row + 1;
        let generics = self.type_params(node);
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                // positional fields (`struct P(A, B)`) reference types too.
                if body.kind() == "ordered_field_declaration_list" {
                    if child.is_named() && !matches!(child.kind(), "attribute_item" | "visibility_modifier" | "line_comment" | "block_comment") {
                        for type_name in self.extract_type_names(child, &generics) {
                            self.type_references.push(TypeReference::new(name.clone(), type_name, line));
                        }
                    }
                    continue;
                }
                if child.kind() == "field_declaration" {
                    let field_name = child
                        .child_by_field_name("name")
                        .map(|n| self.node_text(n))
                        .unwrap_or_else(|| "unnamed".to_string());

                    let field_type = child.child_by_field_name("type").map(|n| self.node_text(n));

                    // Extract type references from field type annotations
                    if let Some(type_node) = child.child_by_field_name("type") {
                        for type_name in self.extract_type_names(type_node, &generics) {
                            self.type_references.push(TypeReference::new(
                                name.clone(),
                                type_name,
                                line,
                            ));
                        }
                    }

                    let field_vis = self.extract_visibility(child);

                    fields.push(Field {
                        name: field_name,
                        type_annotation: field_type,
                        visibility: field_vis,
                        is_static: false,
                        is_constant: false,
                        default_value: None,
                    });
                }
            }
        }

        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let class = ClassEntity {
            name: name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract: false,
            is_interface: false,
            base_classes: Vec::new(),
            implemented_traits: Vec::new(),
            methods: Vec::new(),
            fields,
            doc_comment: self.extract_doc_comment(node),
            attributes: self.with_field_annotations(self.with_annotations(vec![format!("codegraph_scope={}", self.lexical_scope(node))], node, "type"), node),
            type_parameters: self.extract_type_parameters(node),
            body_prefix,
        };
        self.classes.push(class);
    }

    /// Visit an enum declaration
    fn visit_enum(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Enum".to_string());

        let visibility = self.extract_visibility(node);

        // Skip private enums if configured
        if self.config.skip_private && visibility == "private" {
            return;
        }

        // Treat enums as classes with an "enum" attribute
        let body_prefix = node
            .child_by_field_name("body")
            .and_then(|b| b.utf8_text(self.source).ok())
            .filter(|t| !t.is_empty())
            .map(|t| truncate_body_prefix(t))
            .map(|t| t.to_string());

        let class = ClassEntity {
            name: name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            is_abstract: false,
            is_interface: false,
            base_classes: Vec::new(),
            implemented_traits: Vec::new(),
            methods: Vec::new(),
            fields: Vec::new(),
            doc_comment: self.extract_doc_comment(node),
            attributes: self.with_annotations(
                vec!["enum".to_string(), format!("codegraph_scope={}", self.lexical_scope(node)), format!("codegraph_variants={}", self.enum_variants(node)),
                    format!("codegraph_variant_spans={}", self.enum_variant_spans(node))],
                node,
                "type",
            ),
            type_parameters: self.extract_type_parameters(node),
            body_prefix,
        };
        self.classes.push(class);
    }

    /// the 1-based first and last line of each variant of an enum as JSON: name → `[start, end]`.
    fn enum_variant_spans(&self, node: Node) -> String {
        let mut out = serde_json::Map::new();
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for variant in body.named_children(&mut cursor).filter(|c| c.kind() == "enum_variant") {
                let Some(name) = variant.child_by_field_name("name") else { continue };
                let span = [name.start_position().row + 1, variant.end_position().row + 1];
                out.insert(self.node_text(name), serde_json::json!(span));
            }
        }
        serde_json::Value::Object(out).to_string()
    }

    /// the variants of an enum as JSON: name → written types of the positional fields
    /// (`V(A, B)`), `{}` for named fields, `null` for a unit variant.
    fn enum_variants(&self, node: Node) -> String {
        let mut out = serde_json::Map::new();
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for variant in body.named_children(&mut cursor).filter(|c| c.kind() == "enum_variant") {
                let Some(name) = variant.child_by_field_name("name").map(|n| self.node_text(n)) else { continue };
                let value = match variant.child_by_field_name("body") {
                    Some(fields) if fields.kind() == "ordered_field_declaration_list" => {
                        let mut cursor = fields.walk();
                        let types: Vec<serde_json::Value> = fields
                            .children_by_field_name("type", &mut cursor)
                            .map(|t| serde_json::Value::from(self.node_text(t)))
                            .collect();
                        serde_json::Value::Array(types)
                    }
                    Some(_) => serde_json::json!({}),
                    None => serde_json::Value::Null,
                };
                out.insert(name, value);
            }
        }
        serde_json::Value::Object(out).to_string()
    }

    /// Visit a trait declaration
    fn visit_trait(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.node_text(n))
            .unwrap_or_else(|| "Trait".to_string());

        let visibility = self.extract_visibility(node);

        // Skip private traits if configured
        if self.config.skip_private && visibility == "private" {
            return;
        }

        // Extract required methods from the trait body
        let mut required_methods = Vec::new();
        let trait_generics = self.type_params(node);
        let previous_generics = std::mem::replace(&mut self.owner_generics, trait_generics);
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                if child.kind() == "associated_type" {
                    self.record_declaration(child, "type_alias", Some(name.clone()));
                }
                if child.kind() == "function_signature_item" || child.kind() == "function_item" {
                    let method_name = child
                        .child_by_field_name("name")
                        .map(|n| self.node_text(n))
                        .unwrap_or_else(|| "method".to_string());

                    let body = child.child_by_field_name("body");
                    let parameters = self.extract_parameters(child);
                    let func = FunctionEntity {
                        name: method_name.clone(),
                        signature: self.extract_signature(child),
                        visibility: "public".to_string(),
                        line_start: child.start_position().row + 1,
                        line_end: child.end_position().row + 1,
                        is_async: self.is_async(child),
                        is_test: false,
                        is_static: !parameters.iter().any(|p| p.name == "self"),
                        // only a signature without body is abstract.
                        is_abstract: body.is_none(),
                        parameters,
                        return_type: self.extract_return_type(child),
                        doc_comment: self.extract_doc_comment(child),
                        attributes: self.with_annotations(vec![format!("codegraph_scope={}", self.lexical_scope(child))], child, "method"),
                        parent_class: Some(name.clone()),
                        complexity: body.map(|b| self.calculate_complexity(b)),
                        body_prefix: body
                            .and_then(|b| b.utf8_text(self.source).ok())
                            .filter(|t| !t.is_empty())
                            .map(|t| truncate_body_prefix(t).to_string()),
                    };

                    // trait methods are Function nodes too.
                    self.functions.push(func.clone());
                    required_methods.push(func);
                    self.extract_type_refs_from_function(&method_name, child);
                    if body.is_some() {
                        self.visit_method_body(child, method_name);
                    }
                }
            }
        }

        self.owner_generics = previous_generics;

        // Extract parent traits (supertraits); only unqualified names can resolve.
        let mut parent_traits = Vec::new();
        if let Some(bounds) = node.child_by_field_name("bounds") {
            let mut cursor = bounds.walk();
            for child in bounds.children(&mut cursor) {
                if let Some(name) = self.unqualified_type_name(child) {
                    parent_traits.push(name);
                }
            }
        }

        let trait_entity = TraitEntity {
            name: name.clone(),
            visibility,
            line_start: node.start_position().row + 1,
            line_end: node.end_position().row + 1,
            required_methods,
            parent_traits,
            doc_comment: self.extract_doc_comment(node),
            attributes: self.with_annotations(vec![format!("codegraph_scope={}", self.lexical_scope(node))], node, "type"),
        };

        self.traits.push(trait_entity);
    }

    /// Visit an impl block
    fn visit_impl(&mut self, node: Node) {
        // Extract the implementing type
        let implementor = node
            .child_by_field_name("type")
            .map(|n| {
                // Handle generic types like Type<T> - extract just the base name
                let text = self.node_text(n);
                text.split('<').next().unwrap_or(&text).trim().to_string()
            })
            .unwrap_or_else(|| "unknown".to_string());

        // Implements only between unqualified, non-generic names,
        // resolved by the mapper in the impl's lexical scope.
        let impl_generics = self.type_params(node);
        // methods of `impl Trait for T` are marked; an inherent
        // method of the same name elsewhere would take precedence over them.
        let impl_trait = node.child_by_field_name("trait").map(|t| self.node_text(t));
        // the trait path as written (generic arguments dropped) for a plain, non-generic implementor;
        // the cross-file resolver follows it through the module tree and `use` bindings.
        if let (Some(trait_node), Some(type_name)) =
            (node.child_by_field_name("trait"), node.child_by_field_name("type").and_then(|t| self.unqualified_type_name(t)))
        {
            let trait_path = match trait_node.kind() {
                "generic_type" => trait_node.child_by_field_name("type").map(|t| self.node_text(t)),
                "type_identifier" | "scoped_type_identifier" => Some(self.node_text(trait_node)),
                _ => None,
            };
            if let Some(trait_path) = trait_path.filter(|_| !impl_generics.contains(&type_name)) {
                self.impl_trait_refs.push(
                    serde_json::json!({"type": type_name, "scope": self.lexical_scope(node), "trait": trait_path,
                                       "line": node.start_position().row + 1})
                    .to_string(),
                );
            }
        }
        if let Some(trait_node) = node.child_by_field_name("trait") {
            let trait_name = self.unqualified_type_name(trait_node);
            let type_name = node.child_by_field_name("type").and_then(|t| self.unqualified_type_name(t));
            if let (Some(trait_name), Some(type_name)) = (trait_name, type_name) {
                if !impl_generics.contains(&type_name) && !impl_generics.contains(&trait_name) {
                    self.implementations.push(ImplementationRelation {
                        implementor: format!("{}{SCOPE_SEPARATOR}{type_name}", self.lexical_scope(node)),
                        trait_name,
                    });
                }
            }
        }
        let previous_generics = std::mem::replace(&mut self.owner_generics, impl_generics);

        // Set current class context for methods
        let previous_class = self.current_class.clone();
        self.current_class = Some(implementor.clone());

        // Extract methods from impl block body
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                if child.kind() == "type_item" {
                    // associated type of the impl (`type Err = E;`); not a alias of the scope
                    self.record_declaration(child, "type_alias", Some(implementor.clone()));
                }
                if child.kind() == "function_item" {
                    let method_name = child
                        .child_by_field_name("name")
                        .map(|n| self.node_text(n))
                        .unwrap_or_else(|| "method".to_string());

                    let visibility = self.extract_visibility(child);
                    let parameters = self.extract_parameters(child);

                    // Check if it's a static method (no self parameter)
                    let is_static = !parameters.iter().any(|p| p.name == "self");

                    // Calculate complexity from method body
                    let complexity = child
                        .child_by_field_name("body")
                        .map(|body| self.calculate_complexity(body));

                    let func = FunctionEntity {
                        name: method_name.clone(),
                        signature: self.extract_signature(child),
                        visibility,
                        line_start: child.start_position().row + 1,
                        line_end: child.end_position().row + 1,
                        is_async: self.is_async(child),
                        is_test: false,
                        is_static,
                        is_abstract: false,
                        parameters,
                        return_type: self.extract_return_type(child),
                        doc_comment: self.extract_doc_comment(child),
                        attributes: self.with_annotations(impl_attributes(self.lexical_scope(child), impl_trait.as_deref()), child, "method"),
                        parent_class: Some(implementor.clone()),
                        complexity,
                        body_prefix: child
                            .child_by_field_name("body")
                            .and_then(|b| b.utf8_text(self.source).ok())
                            .filter(|t| !t.is_empty())
                            .map(|t| truncate_body_prefix(t))
                            .map(|t| t.to_string()),
                    };

                    self.functions.push(func);

                    // Extract type references from method parameter and return type annotations
                    self.extract_type_refs_from_function(&method_name, child);

                    // Extract calls from method body
                    self.visit_method_body(child, method_name);
                }
            }
        }

        // Restore previous class context
        self.current_class = previous_class;
        self.owner_generics = previous_generics;
    }

    fn use_bindings(&self, node: Node, prefix: &str) -> Vec<String> {
        if node.kind() == "scoped_use_list" {
            let path = node
                .child_by_field_name("path")
                .map(|n| self.node_text(n))
                .unwrap_or_default();
            let next = if prefix.is_empty() {
                path
            } else {
                format!("{prefix}::{path}")
            };
            let mut cursor = node.walk();
            return node
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "use_list")
                .flat_map(|n| self.use_bindings(n, &next))
                .collect();
        }
        if node.kind() == "use_list" {
            let mut cursor = node.walk();
            return node
                .named_children(&mut cursor)
                .flat_map(|n| self.use_bindings(n, prefix))
                .collect();
        }
        let raw = self.node_text(node);
        vec![if prefix.is_empty() {
            raw
        } else {
            format!("{prefix}::{raw}")
        }]
    }

    /// Visit a use declaration
    /// `[pub] extern crate X [as Y];` binds `Y` (or `X`) in its module to the crate `X`, as
    /// `use X [as Y];` does in the 2018+ editions (the extern prelude names `X`).
    fn visit_extern_crate(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name").map(|n| self.node_text(n)) else { return };
        if name == "self" {
            return;
        }
        let binding = match node.child_by_field_name("alias").map(|a| self.node_text(a)) {
            Some(alias) => format!("{name} as {alias}"),
            None => name.clone(),
        };
        self.imports.push(ImportRelation {
            importer: format!("use_scope={}", self.lexical_scope(node)),
            imported: binding.clone(),
            symbols: vec![binding],
            is_wildcard: false,
            alias: None,
        });
    }

    fn visit_use(&mut self, node: Node) {
        // Extract the use tree
        if let Some(use_tree) = node.child_by_field_name("argument") {
            let import_path = self.node_text(use_tree);

            // a `use` binds names only in its own lexical scope.
            let import = ImportRelation {
                importer: format!("use_scope={}", self.lexical_scope(node)),
                imported: import_path,
                symbols: self.use_bindings(use_tree, ""),
                is_wildcard: false,
                alias: None,
            };

            self.imports.push(import);
        }
    }

    /// Visit a method body (impl or trait default) for calls, without an owner
    /// for items nested in the body.
    fn visit_method_body(&mut self, method: Node, name: String) {
        let previous_function = self.current_function.replace(name);
        let previous_class = self.current_class.take();
        let previous_generics = std::mem::take(&mut self.owner_generics);
        if let Some(body) = method.child_by_field_name("body") {
            self.visit_body_for_calls(body, self.source, 0, None, None);
        }
        self.owner_generics = previous_generics;
        self.current_class = previous_class;
        self.current_function = previous_function;
    }

    /// Visit a call expression and record the caller→callee relationship.
    /// `src`/`rows` locate `node` (a macro argument is re-parsed from its own
    /// buffer); `anchor` is the original macro node used for local bindings.
    fn visit_call_expression(&mut self, node: Node, src: &[u8], rows: usize, anchor: Option<Node>, reason: Option<&str>) {
        let caller = match &self.current_function {
            Some(name) => name.clone(),
            None => return,
        };

        let callee = Self::extract_callee_name(src, node);
        // `self(…)` (a callable receiver) is a site too, never resolved.
        if callee.is_empty() {
            return;
        }

        let mut call = CallRelation::new(caller, callee.clone(), Self::call_site_row(node) + 1 + rows);
        // A parameter/local binding can be a closure or function pointer. Static
        // name equality with a file-level function does not prove its target.
        let mut parent = anchor.unwrap_or(node).parent();
        while let Some(owner) = parent {
            if owner.kind() == "function_item" {
                if Self::has_value_binding(owner, self.source, &callee) {
                    call.is_direct = false;
                }
                break;
            }
            parent = owner.parent();
        }
        if let Some(reason) = reason {
            call = annotate(call, reason);
        }
        // a method site in the arguments of a std macro that evaluates them (no `reason`) has
        // its receiver chain too; bindings are read in the token tree, then at the macro in the enclosing fn
        if let (Some(macro_node), None, false) = (anchor, reason, call.caller == FILE_MACRO_CALLER) {
            if let Some(function) = node.child_by_field_name("function").filter(|f| f.kind() == "field_expression") {
                let method = function.child_by_field_name("field").map(|f| text(src, f)).unwrap_or_default();
                let m = Mac { src, anchor: Some(macro_node) };
                if let Some((source, steps)) = function.child_by_field_name("value").and_then(|v| self.receiver_chain(v, node, 0, m)) {
                    let chain = serde_json::json!({"source": source, "steps": steps, "method": method});
                    self.receiver_chains.push((self.calls.len(), chain.to_string()));
                }
            }
        }
        if anchor.is_some() {
            self.macro_sites.push(self.calls.len());
            if call.caller == FILE_MACRO_CALLER {
                if let Some(m) = &self.item_macro {
                    let first = callee.split("::").next().unwrap_or("");
                    // the top-level token of the invocation holding the site
                    let tok = (m.depth == 1)
                        .then(|| (node.start_byte() + m.args_start).checked_sub(m.prefix))
                        .flatten()
                        .and_then(|at| m.tokens.iter().position(|(s, e)| *s <= at && at < *e));
                    let info = serde_json::json!({
                        "macro": m.name, "scope": m.scope, "args": m.args, "arg": if m.depth == 1 { m.arg } else { None },
                        "nested": m.depth > 1, "bound": m.bound.contains(first), "idents": m.idents, "inv": m.ordinal, "tok": tok,
                    });
                    self.item_macro_sites.push((self.calls.len(), info.to_string()));
                }
            }
        } else if let Some(function) = node.child_by_field_name("function").filter(|f| f.kind() == "field_expression") {
            // receiver chain of `x.m(…)` / `T::new(…).a(…).m(…)`
            let method = function.child_by_field_name("field").map(|f| text(src, f)).unwrap_or_default();
            if let Some((source, steps)) = function.child_by_field_name("value").and_then(|v| self.receiver_chain(v, node, 0, Mac { src: self.source, anchor: None })) {
                let chain = serde_json::json!({"source": source, "steps": steps, "method": method});
                self.receiver_chains.push((self.calls.len(), chain.to_string()));
            }
        }
        self.calls.push(call);
    }

    /// `(source, steps)` of a receiver: the source is `T::assoc(…)` / `a::f(…)`
    /// (`{"kind":"path"}`), `f(…)` (`{"kind":"free"}`), `self` or the annotated type of a `let` (`{"kind":"type"}`);
    /// the steps are method calls (`{"method"}`) and field reads (`{"field"}`); a local name follows the last `let`
    /// that dominates the site.
    fn receiver_chain(&self, expr: Node, site: Node, depth: usize, m: Mac) -> Option<(serde_json::Value, Vec<serde_json::Value>)> {
        // up to 32 steps
        if depth > 40 {
            return None;
        }
        match expr.kind() {
            "parenthesized_expression" => self.receiver_chain(expr.named_child(0)?, site, depth + 1, m),
            // `&x`, `&mut x`, `*x` keep the receiver type (auto-ref / auto-deref)
            "reference_expression" => self.receiver_chain(expr.child_by_field_name("value")?, site, depth + 1, m),
            // an explicit `*x` is a step: a type with a `Deref` of its own is left through it
            "unary_expression" if text(m.src, expr).starts_with('*') => {
                let inner = expr.named_child(0)?;
                let (source, mut steps) = self.receiver_chain(inner, site, depth + 1, m)?;
                if !Self::written_reference(inner, m.src) {
                    steps.push(serde_json::json!({"deref": true}));
                }
                Some((source, steps))
            }
            // `v[i]`
            "index_expression" => {
                let (source, mut steps) = self.receiver_chain(expr.named_child(0)?, site, depth + 1, m)?;
                steps.push(serde_json::json!({"index": true}));
                Some((source, steps))
            }
            // `T { … }`, `E::V { … }`
            "struct_expression" => {
                let name = expr.child_by_field_name("name")?;
                if name.kind() == "generic_type_with_turbofish" {
                    return None;
                }
                Some((serde_json::json!({"kind": "ctor", "path": text(m.src, name)}), Vec::new()))
            }
            // a unit variant `E::V`
            "scoped_identifier" => Some((serde_json::json!({"kind": "ctor", "path": text(m.src, expr), "unit": true}), Vec::new())),
            // `x.await` and `x?` are steps of the chain
            "await_expression" | "try_expression" => {
                let (source, mut steps) = self.receiver_chain(expr.named_child(0)?, site, depth + 1, m)?;
                let step = if expr.kind() == "await_expression" { "await" } else { "try" };
                steps.push(serde_json::json!({ step: true }));
                Some((source, steps))
            }
            "self" => Some((serde_json::json!({"kind": "self"}), Vec::new())),
            "field_expression" => {
                let (source, mut steps) = self.receiver_chain(expr.child_by_field_name("value")?, site, depth + 1, m)?;
                steps.push(serde_json::json!({"field": text(m.src, expr.child_by_field_name("field")?)}));
                Some((source, steps))
            }
            "call_expression" => {
                let function = expr.child_by_field_name("function")?;
                match function.kind() {
                    "field_expression" => {
                        let (source, mut steps) = self.receiver_chain(function.child_by_field_name("value")?, site, depth + 1, m)?;
                        steps.push(serde_json::json!({"method": text(m.src, function.child_by_field_name("field")?)}));
                        Some((source, steps))
                    }
                    "scoped_identifier" => {
                        let path = function.child_by_field_name("path")?;
                        if matches!(path.kind(), "generic_type" | "bracketed_type") {
                            return None;
                        }
                        let name = text(m.src, function.child_by_field_name("name")?);
                        Some((serde_json::json!({"kind": "path", "type": text(m.src, path), "assoc": name}), Vec::new()))
                    }
                    "identifier" => {
                        let name = text(m.src, function);
                        // a local closure or fn pointer (any binding of the name in the function) is not the free function
                        let mut owner = site.parent();
                        while let Some(o) = owner.filter(|o| o.kind() != "function_item") {
                            owner = o.parent();
                        }
                        if Self::has_value_binding(owner?, m.src, &name) {
                            return None;
                        }
                        // and none in the fn around the macro
                        if let Some(anchor) = m.anchor {
                            let mut owner = anchor.parent();
                            while let Some(o) = owner.filter(|o| o.kind() != "function_item") {
                                owner = o.parent();
                            }
                            if Self::has_value_binding(owner?, self.source, &name) {
                                return None;
                            }
                        }
                        Some((serde_json::json!({"kind": "free", "callee": name}), Vec::new()))
                    }
                    _ => None,
                }
            }
            "identifier" => {
                let name = text(m.src, expr);
                self.identifier_chain(site, &name, depth, m)
            }
            _ => None,
        }
    }

    /// The chain of a local name: the `let` that dominates the site, else the innermost pattern binding, else the fn
    /// parameter. in a macro token tree (`m.anchor`), a name bound nowhere in the tree is
    /// looked up at the macro in the enclosing fn.
    fn identifier_chain(&self, site: Node, name: &str, depth: usize, m: Mac) -> Option<(serde_json::Value, Vec<serde_json::Value>)> {
        if let Some(binding) = Self::dominating_let(site, m.src, name) {
            if let Some(ty) = binding.child_by_field_name("type") {
                // the written type with its containers
                return self.written_source(ty, site, m).map(|source| (source, Vec::new()));
            }
            return self.receiver_chain(binding.child_by_field_name("value")?, binding, depth + 1, m);
        }
        if let Some(anchor) = m.anchor {
            let mut root = site;
            while let Some(p) = root.parent() {
                root = p;
            }
            let mut bindings = Vec::new();
            Self::collect_bindings(root, m.src, name, &mut bindings);
            if bindings.is_empty() {
                return self.identifier_chain(anchor, name, depth + 1, Mac { src: self.source, anchor: None });
            }
        }
        // the innermost binding of the name in scope
        if let Some(chain) = self.pattern_binding_chain(site, name, depth, m) {
            return Some(chain);
        }
        // an annotated fn parameter with no other binding of the name before
        let parameter = Self::parameter_node(site, m.src, name)?;
        self.written_source(parameter.child_by_field_name("type")?, site, m).map(|source| (source, Vec::new()))
    }

    /// the fn parameter `name` (plain identifier pattern, `mut` allowed) when no other binding
    /// of `name` in the fn starts before `site` (a `let`, closure parameter, `for`, `if let`, match arm or pattern
    /// would shadow it).
    fn parameter_node<'t>(site: Node<'t>, source: &[u8], name: &str) -> Option<Node<'t>> {
        let mut owner = site.parent();
        while let Some(o) = owner.filter(|o| o.kind() != "function_item") {
            owner = o.parent();
        }
        let owner = owner?;
        let parameters = owner.child_by_field_name("parameters")?;
        let mut cursor = parameters.walk();
        let parameter = parameters
            .named_children(&mut cursor)
            .find(|p| p.kind() == "parameter" && p.child_by_field_name("pattern").is_some_and(|x| x.kind() == "identifier" && x.utf8_text(source).ok() == Some(name)))?;
        let mut bindings = Vec::new();
        Self::collect_bindings(owner, source, name, &mut bindings);
        if bindings.iter().any(|b| *b != parameter && b.start_byte() < site.start_byte()) {
            return None;
        }
        Some(parameter)
    }

    /// the type parameters in scope at `site` (enclosing fn, impl and trait) with the trait
    /// bounds written for them (`<T: A + B>` and `where T: A`), as paths without generic arguments.
    fn generic_bounds(&self, site: Node, src: &[u8]) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        let mut up = Some(site);
        while let Some(node) = up {
            if matches!(node.kind(), "function_item" | "impl_item" | "trait_item" | "function_signature_item") {
                if let Some(params) = node.child_by_field_name("type_parameters") {
                    let mut cursor = params.walk();
                    for p in params.named_children(&mut cursor).filter(|p| p.kind() == "type_parameter") {
                        let Some(name) = p.child_by_field_name("name").map(|n| text(src, n)) else { continue };
                        let bounds = p.child_by_field_name("bounds").map(|b| self.bound_paths(b, src)).unwrap_or_default();
                        out.push((name, bounds));
                    }
                }
                let mut cursor = node.walk();
                let where_clause = node.children(&mut cursor).find(|c| c.kind() == "where_clause");
                if let Some(clause) = where_clause {
                    let mut cursor = clause.walk();
                    for predicate in clause.named_children(&mut cursor).filter(|c| c.kind() == "where_predicate") {
                        let (Some(left), Some(bounds)) = (predicate.child_by_field_name("left"), predicate.child_by_field_name("bounds")) else { continue };
                        let left = text(src, left);
                        let paths = self.bound_paths(bounds, src);
                        match out.iter_mut().find(|(n, _)| *n == left) {
                            Some((_, b)) => b.extend(paths),
                            None => out.push((left, paths)),
                        }
                    }
                }
            }
            up = node.parent();
        }
        out
    }

    /// the trait paths of a `trait_bounds` / bounded type (lifetimes, `?Sized`, `use<…>`
    /// dropped; `Tr<X>` read as `Tr`); a `for<'a> Fn(…)` or other form is kept as written (never a repository trait).
    fn bound_paths(&self, bounds: Node, src: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut cursor = bounds.walk();
        for b in bounds.named_children(&mut cursor) {
            match b.kind() {
                "type_identifier" | "scoped_type_identifier" => out.push(text(src, b)),
                "generic_type" => {
                    if let Some(t) = b.child_by_field_name("type") {
                        out.push(text(src, t));
                    }
                }
                "bounded_type" => out.extend(self.bound_paths(b, src)),
                "lifetime" | "removed_trait_bound" | "use_bounds" => {}
                _ => out.push(text(src, b)),
            }
        }
        out
    }

    /// a written type as a chain source (`{"kind":"written"}`):
    /// references dropped; `dyn A + B` / `impl A + B` and a type parameter with bounds read as `dyn …` (the server
    /// keeps the repository traits); a type naming a type parameter anywhere else is unknown.
    fn written_source(&self, ty: Node, site: Node, m: Mac) -> Option<serde_json::Value> {
        let mut ty = ty;
        while ty.kind() == "reference_type" {
            ty = ty.child_by_field_name("type")?;
        }
        let mut generics = self.generic_bounds(site, m.src);
        if let Some(anchor) = m.anchor {
            generics.extend(self.generic_bounds(anchor, self.source));
        }
        let text = match ty.kind() {
            "dynamic_type" | "abstract_type" => {
                let t = ty.child_by_field_name("trait")?;
                let paths = if t.kind() == "bounded_type" { self.bound_paths(t, m.src) } else { self.bound_paths(ty, m.src) };
                format!("dyn {}", paths.join(" + "))
            }
            "type_identifier" if generics.iter().any(|(n, _)| *n == text(m.src, ty)) => {
                let name = text(m.src, ty);
                let bounds: Vec<String> = generics.iter().filter(|(n, _)| *n == name).flat_map(|(_, b)| b.clone()).collect();
                if bounds.is_empty() {
                    return None;
                }
                format!("dyn {}", bounds.join(" + "))
            }
            _ => {
                let written = text(m.src, ty);
                if written.contains("impl ") {
                    return None;
                }
                // a type parameter in scope is unknown: as the base it gives no type; as a generic argument it is
                // written `_` (the server never resolves it: `Vec<T>` has an unknown element, `S<M, W>` is `S`)
                let mut out = String::new();
                let mut word = String::new();
                for c in written.chars().chain(std::iter::once(' ')) {
                    if c.is_alphanumeric() || c == '_' {
                        word.push(c);
                        continue;
                    }
                    if generics.iter().any(|(n, _)| *n == word) && !out.ends_with('\'') {
                        out.push('_');
                    } else {
                        out.push_str(&word);
                    }
                    word.clear();
                    out.push(c);
                }
                let out = out.trim_end().to_owned();
                if out.trim_start_matches(['&', ' ']).trim_start_matches("mut ").starts_with('_') {
                    return None;
                }
                out
            }
        };
        Some(serde_json::json!({"kind": "written", "type": text}))
    }

    /// the chain of a name bound by the innermost pattern in scope at
    /// `site` — `for x in e`, `if let`/`while let`/`let … else`/match arm `Some(x)`/`Ok(x)`/`Err(x)`/`E::V(…, x, …)`,
    /// the single parameter of a closure passed last to a method — when that binding is the latest one of the name
    /// visible at the site (a `let` of the name is handled by `dominating_let`; a fn parameter by `parameter_node`).
    fn pattern_binding_chain(&self, site: Node, name: &str, depth: usize, m: Mac) -> Option<(serde_json::Value, Vec<serde_json::Value>)> {
        let mut owner = site.parent();
        while let Some(o) = owner.filter(|o| o.kind() != "function_item") {
            owner = o.parent();
        }
        let owner = owner?;
        let mut bindings = Vec::new();
        Self::collect_bindings(owner, m.src, name, &mut bindings);
        let encloses = |n: Node, at: Node| n.start_byte() <= at.start_byte() && n.end_byte() >= at.end_byte();
        // the region where each binding is visible
        let visible = |b: Node| -> bool {
            match b.kind() {
                "let_declaration" => b.end_byte() <= site.start_byte() && b.parent().is_some_and(|block| encloses(block, site)),
                "parameter" => b.parent().is_some_and(|p| p.kind() == "parameters"),
                "closure_parameters" => b.parent().and_then(|c| c.child_by_field_name("body")).is_some_and(|body| encloses(body, site)),
                "for_expression" => b.child_by_field_name("body").is_some_and(|body| encloses(body, site)),
                "let_condition" => {
                    let mut up = b.parent();
                    while let Some(u) = up.filter(|u| !matches!(u.kind(), "if_expression" | "while_expression" | "match_arm")) {
                        up = u.parent();
                    }
                    match up {
                        Some(u) if u.kind() == "match_arm" => u.child_by_field_name("value").is_some_and(|v| encloses(v, site)),
                        Some(u) => u.child_by_field_name("consequence").or_else(|| u.child_by_field_name("body")).is_some_and(|c| encloses(c, site)),
                        None => false,
                    }
                }
                "match_pattern" => b.parent().and_then(|arm| arm.child_by_field_name("value")).is_some_and(|v| encloses(v, site)),
                _ => false,
            }
        };
        let latest = bindings.iter().copied().filter(|b| visible(*b)).max_by_key(|b| b.start_byte())?;
        match latest.kind() {
            "for_expression" => {
                let pattern = latest.child_by_field_name("pattern")?;
                if !Self::binds_plainly(pattern, m.src, name) {
                    return None;
                }
                let (source, mut steps) = self.receiver_chain(latest.child_by_field_name("value")?, latest, depth + 1, m)?;
                steps.push(serde_json::json!({"elem": true}));
                Some((source, steps))
            }
            "let_condition" => {
                let step = self.constructor_pattern_step(latest.child_by_field_name("pattern")?, name, m.src)?;
                let (source, mut steps) = self.receiver_chain(latest.child_by_field_name("value")?, latest, depth + 1, m)?;
                steps.push(step);
                Some((source, steps))
            }
            "let_declaration" if latest.child_by_field_name("alternative").is_some() => {
                let step = self.constructor_pattern_step(latest.child_by_field_name("pattern")?, name, m.src)?;
                let (source, mut steps) = self.receiver_chain(latest.child_by_field_name("value")?, latest, depth + 1, m)?;
                steps.push(step);
                Some((source, steps))
            }
            "match_pattern" => {
                let mut cursor = latest.walk();
                let pattern = latest.named_children(&mut cursor).find(|c| latest.child_by_field_name("condition") != Some(*c))?;
                let step = self.constructor_pattern_step(pattern, name, m.src)?;
                let mut up = latest.parent();
                while let Some(u) = up.filter(|u| u.kind() != "match_expression") {
                    up = u.parent();
                }
                let scrutinee = up?.child_by_field_name("value")?;
                let (source, mut steps) = self.receiver_chain(scrutinee, up?, depth + 1, m)?;
                steps.push(step);
                Some((source, steps))
            }
            "closure_parameters" => {
                let mut cursor = latest.walk();
                let params: Vec<Node> = latest.named_children(&mut cursor).collect();
                let [param] = params[..] else { return None };
                let closure = latest.parent()?;
                if param.kind() == "parameter" {
                    // `|x: T|`: the written type
                    if !param.child_by_field_name("pattern").is_some_and(|p| Self::binds_plainly(p, m.src, name)) {
                        return None;
                    }
                    return self.written_source(param.child_by_field_name("type")?, site, m).map(|s| (s, Vec::new()));
                }
                if !Self::binds_plainly(param, m.src, name) {
                    return None;
                }
                // the closure is the last argument of `recv.adapter(…)`
                let arguments = closure.parent().filter(|a| a.kind() == "arguments")?;
                let mut cursor = arguments.walk();
                if arguments.named_children(&mut cursor).last() != Some(closure) {
                    return None;
                }
                let call = arguments.parent().filter(|c| c.kind() == "call_expression")?;
                let function = call.child_by_field_name("function").filter(|f| f.kind() == "field_expression")?;
                let adapter = text(m.src, function.child_by_field_name("field")?);
                let (source, mut steps) = self.receiver_chain(function.child_by_field_name("value")?, call, depth + 1, m)?;
                steps.push(serde_json::json!({"closure": adapter}));
                Some((source, steps))
            }
            _ => None,
        }
    }

    /// `x`, `mut x`, `ref x`, `ref mut x`, `&x`, `&mut x` binding `name`.
    fn binds_plainly(pattern: Node, source: &[u8], name: &str) -> bool {
        match pattern.kind() {
            "identifier" => pattern.utf8_text(source).ok() == Some(name),
            "mut_pattern" | "ref_pattern" | "reference_pattern" => {
                let mut cursor = pattern.walk();
                let inner: Vec<Node> = pattern.named_children(&mut cursor).filter(|c| c.kind() != "mutable_specifier").collect();
                matches!(inner[..], [p] if Self::binds_plainly(p, source, name))
            }
            _ => false,
        }
    }

    /// the step of a constructor pattern binding `name` directly at one position:
    /// `Some(x)`/`Ok(x)`/`Err(x)` → `{"pattern": ctor}`; `E::V(…, x, …)` → `{"variant": "E::V", "index": i}`.
    fn constructor_pattern_step(&self, pattern: Node, name: &str, src: &[u8]) -> Option<serde_json::Value> {
        let mut pattern = pattern;
        while pattern.kind() == "reference_pattern" {
            let mut cursor = pattern.walk();
            pattern = pattern.named_children(&mut cursor).find(|c| c.kind() != "mutable_specifier")?;
        }
        if pattern.kind() != "tuple_struct_pattern" {
            return None;
        }
        let ty = pattern.child_by_field_name("type")?;
        let ctor = text(src, ty);
        let mut cursor = pattern.walk();
        let elements: Vec<Node> = pattern.named_children(&mut cursor).filter(|c| *c != ty).collect();
        let at = elements.iter().position(|e| Self::binds_plainly(*e, src, name))?;
        if elements.iter().any(|e| text(src, *e) == "..") {
            return None;
        }
        match ctor.as_str() {
            "Some" | "Ok" | "Err" if elements.len() == 1 => Some(serde_json::json!({"pattern": ctor})),
            "Some" | "Ok" | "Err" => None,
            _ => Some(serde_json::json!({"variant": ctor, "index": at})),
        }
    }

    /// the last `let name` (plain identifier pattern) before `site` in a block containing it, provided no
    /// other binding of `name` after it (closure or fn parameter, `for`, `if let`/`while let`, match arm, pattern `let`)
    /// is still in scope at the site. Fn parameters before it are shadowed by it.
    fn dominating_let<'t>(site: Node<'t>, source: &[u8], name: &str) -> Option<Node<'t>> {
        let mut owner = site.parent();
        while let Some(o) = owner {
            if o.kind() == "function_item" {
                break;
            }
            owner = o.parent();
        }
        let owner = owner?;
        let mut bindings = Vec::new();
        Self::collect_bindings(owner, source, name, &mut bindings);
        let encloses = |n: Node, at: Node| n.start_byte() <= at.start_byte() && n.end_byte() >= at.end_byte();
        let chosen = bindings
            .iter()
            .copied()
            .filter(|b| {
                b.kind() == "let_declaration"
                    && b.end_byte() <= site.start_byte()
                    && b.child_by_field_name("pattern").is_some_and(|p| p.kind() == "identifier" && p.utf8_text(source).ok() == Some(name))
                    && b.parent().is_some_and(|block| encloses(block, site))
            })
            .max_by_key(|b| b.start_byte())?;
        for other in &bindings {
            if *other == chosen || other.start_byte() <= chosen.start_byte() || other.start_byte() >= site.start_byte() {
                continue;
            }
            // a `let` binds only after its statement (`let c = c.f();` reads the previous binding)
            if other.kind() == "let_declaration" && other.end_byte() > site.start_byte() {
                continue;
            }
            // the construct whose scope the other binding opens
            let scope = match other.kind() {
                "let_declaration" => other.parent(),
                "closure_parameters" => other.parent(),
                "let_condition" => {
                    let mut up = other.parent();
                    while let Some(u) = up {
                        if matches!(u.kind(), "if_expression" | "while_expression") {
                            break;
                        }
                        up = u.parent();
                    }
                    up
                }
                "match_pattern" => other.parent(),
                _ => Some(*other),
            };
            if scope.is_none_or(|s| encloses(s, site)) {
                return None;
            }
        }
        Some(chosen)
    }

    fn collect_bindings<'t>(node: Node<'t>, source: &[u8], name: &str, out: &mut Vec<Node<'t>>) {
        let pattern = match node.kind() {
            "parameter" | "let_declaration" | "for_expression" | "let_condition" => node.child_by_field_name("pattern"),
            "closure_parameters" | "match_pattern" => Some(node),
            _ => None,
        };
        if let Some(pattern) = pattern {
            let text = pattern.utf8_text(source).unwrap_or("");
            if text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|token| token == name) {
                out.push(node);
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            Self::collect_bindings(child, source, name, out);
        }
    }

    /// `x` is `self` of `&self`, or a parameter written `x: &T`: `*x` only removes the reference.
    fn written_reference(x: Node, source: &[u8]) -> bool {
        let name = text(source, x);
        let mut n = x;
        while let Some(p) = n.parent() {
            if p.kind() == "function_item" {
                let Some(list) = p.child_by_field_name("parameters") else { return false };
                let mut c = list.walk();
                let found = list.named_children(&mut c).any(|q| match q.kind() {
                    "self_parameter" => name == "self" && text(source, q).starts_with('&'),
                    "parameter" => q.child_by_field_name("pattern").is_some_and(|n| text(source, n) == name)
                        && q.child_by_field_name("type").is_some_and(|t| t.kind() == "reference_type"),
                    _ => false,
                });
                return found && !Self::shadowed(p, x, source, &name);
            }
            n = p;
        }
        false
    }

    /// A `let` before `x` binds `name` again.
    fn shadowed(function: Node, x: Node, source: &[u8], name: &str) -> bool {
        let mut bindings = Vec::new();
        Self::collect_bindings(function, source, name, &mut bindings);
        bindings.iter().any(|b| b.kind() != "parameter" && b.start_byte() < x.start_byte())
    }

    fn has_value_binding(node: Node, source: &[u8], name: &str) -> bool {
        // every pattern position binds (parameters, `let`,
        // closure parameters, `for`, `if let`/`while let`, match arms).
        let pattern = match node.kind() {
            "parameter" | "let_declaration" | "for_expression" | "let_condition" => node.child_by_field_name("pattern"),
            "closure_parameters" | "match_pattern" => Some(node),
            _ => None,
        };
        {
            if let Some(pattern) = pattern {
                let text = pattern.utf8_text(source).unwrap_or("");
                if text
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|token| token == name)
                {
                    return true;
                }
            }
        }
        // a `static`, a `const` or a tuple struct declared in the body
        if matches!(node.kind(), "static_item" | "const_item" | "struct_item")
            && node.child_by_field_name("name").is_some_and(|n| n.utf8_text(source).is_ok_and(|t| t == name))
            // (the construction of the struct itself is not a call of a value)
            && (node.kind() != "struct_item" || source.windows(name.len() + 3).any(|w| w.starts_with(b"fn ") && &w[3..] == name.as_bytes()))
        {
            return true;
        }
        let mut cursor = node.walk();
        let found = node
            .children(&mut cursor)
            .any(|child| Self::has_value_binding(child, source, name));
        found
    }

    /// the row of a call site is the row of the called name: in a chain broken over lines
    /// (`builder()⏎ .at_commit(x)`) the method name, not the start of the whole receiver chain.
    fn call_site_row(node: Node) -> usize {
        let mut function = node.child_by_field_name("function");
        if let Some(generic) = function.filter(|f| f.kind() == "generic_function") {
            function = generic.child_by_field_name("function");
        }
        function
            .and_then(|f| if f.kind() == "field_expression" { f.child_by_field_name("field") } else { Some(f) })
            .map_or(node.start_position().row, |name| name.start_position().row)
    }

    /// Extract the callee text from a call expression node.
    fn extract_callee_name(src: &[u8], node: Node) -> String {
        // Preserve namespace/receiver evidence; reducing to the last segment can
        // turn an external call into a false local edge.
        node.child_by_field_name("function").map(|f| text(src, f)).unwrap_or_default()
    }

    /// Calculate cyclomatic complexity for a function body
    fn calculate_complexity(&self, body: Node) -> ComplexityMetrics {
        let mut builder = ComplexityBuilder::new();
        self.visit_for_complexity(body, &mut builder);
        builder.build()
    }

    /// Recursively walk AST counting complexity-contributing nodes
    fn visit_for_complexity(&self, node: Node, builder: &mut ComplexityBuilder) {
        match node.kind() {
            // Branches
            "if_expression" => {
                builder.add_branch();
                builder.enter_scope();
            }
            "else_clause" => {
                builder.add_branch();
            }
            // Match expression (each arm is a decision path)
            "match_expression" => {
                builder.enter_scope();
            }
            "match_arm" => {
                builder.add_branch();
            }
            // Loops
            "loop_expression" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "while_expression" | "while_let_expression" => {
                builder.add_loop();
                builder.enter_scope();
            }
            "for_expression" => {
                builder.add_loop();
                builder.enter_scope();
            }
            // Logical operators (&& / ||)
            "binary_expression" => {
                if let Some(op) = node.child_by_field_name("operator") {
                    let op_text = self.node_text(op);
                    if op_text == "&&" || op_text == "||" {
                        builder.add_logical_operator();
                    }
                }
            }
            // ? operator (early return on error)
            "try_expression" => {
                builder.add_early_return();
            }
            // Closures add a scope level
            "closure_expression" => {
                builder.enter_scope();
            }
            _ => {}
        }

        // Recurse into children
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_for_complexity(child, builder);
        }

        // Exit scope for control structures
        match node.kind() {
            "if_expression"
            | "match_expression"
            | "loop_expression"
            | "while_expression"
            | "while_let_expression"
            | "for_expression"
            | "closure_expression" => {
                builder.exit_scope();
            }
            _ => {}
        }
    }

    /// Recursively visit a node's children looking for call expressions.
    /// Outside macro buffers (`anchor` is None) nested items are extracted too.
    fn visit_body_for_calls(&mut self, node: Node, src: &[u8], rows: usize, anchor: Option<Node>, reason: Option<&str>) {
        if anchor.is_none() {
            // items declared inside a function body.
            match node.kind() {
                "function_item" => return self.visit_function(node),
                "struct_item" | "union_item" => return self.visit_struct(node),
                "enum_item" => return self.visit_enum(node),
                "type_item" => return self.visit_type_alias(node),
                "trait_item" => return self.visit_trait(node),
                "impl_item" => return self.visit_impl(node),
                "use_declaration" => return self.visit_use(node),
                "extern_crate_declaration" => return self.visit_extern_crate(node),
                "mod_item" => return self.visit_node(node),
                _ => {}
            }
        } else if node.kind().ends_with("_item") {
            return;
        }
        match node.kind() {
            "call_expression" => self.visit_call_expression(node, src, rows, anchor, reason),
            // token trees are re-parsed, never scanned as text.
            "macro_invocation" => return self.visit_macro(node, src, rows, anchor, reason),
            // `Self::method` used as a value; `self.field` is a field read, not a
            // call.
            "scoped_identifier" => self.visit_method_reference(node, src, rows),
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit_body_for_calls(child, src, rows, anchor, reason);
        }
    }

    /// Analyse macro arguments as expressions when the token tree is a list of
    /// expressions (`[a, b]` or `[a; n]`), else the macro stays opaque.
    fn visit_macro(&mut self, node: Node, src: &[u8], rows: usize, anchor: Option<Node>, reason: Option<&str>) {
        let path = node.child_by_field_name("macro").map(|m| text(src, m)).unwrap_or_default();
        let name = path.rsplit("::").next().unwrap_or("").to_string();
        if name.is_empty() || OPAQUE_MACROS.contains(&name.as_str()) {
            return;
        }
        let mut cursor = node.walk();
        let Some(tree) = node.children(&mut cursor).find(|c| c.kind() == "token_tree") else { return };
        let start = tree.start_byte() + 1;
        let mut end = tree.end_byte().saturating_sub(1);
        if PATTERN_MACROS.contains(&name.as_str()) {
            let mut cursor = tree.walk();
            let comma = tree.children(&mut cursor).find(|c| c.kind() == ",").map(|c| c.start_byte());
            if let Some(comma) = comma {
                end = comma;
            }
        }
        if end <= start {
            return;
        }
        let Ok(arguments) = std::str::from_utf8(&src[start..end]) else { return };
        // The buffer keeps the argument bytes on the macro's rows: prefix and
        // suffix contain no line break.
        let buffer = format!("fn a(){{[{arguments}];}}");
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&tree_sitter_rust::LANGUAGE.into()).is_err() {
            return;
        }
        let Some(parsed) = parser.parse(&buffer, None) else { return };
        let rows = rows + tree.start_position().row;
        let anchor = anchor.or(Some(node));
        if let Some(m) = self.item_macro.as_mut() {
            m.depth += 1;
            if m.depth == 1 {
                m.args_start = start;
            }
        }
        self.visit_macro_buffer(&parsed, &buffer, &name, rows, anchor, reason);
        if let Some(m) = self.item_macro.as_mut() {
            m.depth -= 1;
        }
    }

    fn visit_macro_buffer(&mut self, parsed: &tree_sitter::Tree, buffer: &str, name: &str, rows: usize, anchor: Option<Node>, reason: Option<&str>) {
        let outer = self.item_macro.as_ref().is_some_and(|m| m.depth == 1);
        if !parsed.root_node().has_error() {
            let Some(list) = Self::find_kind(parsed.root_node(), "array_expression", 7) else { return };
            let reason = match reason {
                Some(outer) => Some(outer),
                None if EVALUATING_MACROS.contains(&name) => None,
                None => Some("macro_argument"),
            };
            let mut cursor = list.walk();
            let children: Vec<Node> = list.named_children(&mut cursor).collect();
            if outer {
                if let Some(m) = self.item_macro.as_mut() {
                    m.prefix = "fn a(){[".len();
                }
                let idents = children.iter().filter(|c| c.kind() == "identifier").map(|c| text(buffer.as_bytes(), *c)).collect();
                if let Some(m) = self.item_macro.as_mut() {
                    m.args = Some(children.len());
                    m.idents = idents;
                }
            }
            for (i, child) in children.into_iter().enumerate() {
                if outer {
                    let mut bound = std::collections::HashSet::new();
                    Self::bound_names(child, buffer.as_bytes(), &mut bound);
                    if let Some(m) = self.item_macro.as_mut() {
                        m.arg = Some(i);
                        m.bound = bound;
                    }
                }
                self.visit_body_for_calls(child, buffer.as_bytes(), rows, anchor, reason);
            }
            if outer {
                if let Some(m) = self.item_macro.as_mut() {
                    m.arg = None;
                    m.bound.clear();
                }
            }
            return;
        }
        if PATTERN_MACROS.contains(&name) {
            return;
        }
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&tree_sitter_rust::LANGUAGE.into()).is_err() {
            return;
        }
        let arguments = &buffer["fn a(){[".len()..buffer.len() - "];}".len()];
        // Fallback: a valid statement block (`m! { f(); }`); evaluation by the
        // macro is not proven, so its sites stay `macro_argument`.
        let block = format!("fn a(){{{arguments}\n}}");
        let Some(parsed) = parser.parse(&block, None) else { return };
        if parsed.root_node().has_error() {
            // a token tree that is neither expressions nor a block (`json!({"k": g.f()})`)
            // keeps its well-formed calls and nested macros as open `macro_argument` sites, never resolved; item-level
            // invocations keep their own bookkeeping and are not salvaged
            if !outer {
                self.salvage_macro_fragments(arguments, rows, anchor, reason.unwrap_or("macro_argument"), 0);
            }
            return;
        }
        let Some(body) = Self::find_kind(parsed.root_node(), "block", 6) else { return };
        if outer {
            // the sites of a statement-like token tree, with the names it binds
            let mut bound = std::collections::HashSet::new();
            Self::bound_names(body, block.as_bytes(), &mut bound);
            if let Some(m) = self.item_macro.as_mut() {
                m.prefix = "fn a(){".len();
                m.bound = bound;
            }
        }
        let mut cursor = body.walk();
        for child in body.named_children(&mut cursor) {
            self.visit_body_for_calls(child, block.as_bytes(), rows, anchor, Some(reason.unwrap_or("macro_argument")));
        }
    }

    /// the fragments of a token tree between its top-level separators (`,` `;` `:` `=>`,
    /// outside brackets, string and char literals), each re-parsed as an expression; a fragment that is not one but is
    /// a bracketed group is split again inside. The sites found are visited with `reason` (open, never resolved), on the
    /// rows of the fragment.
    fn salvage_macro_fragments(&mut self, text: &str, rows: usize, anchor: Option<Node>, reason: &str, depth: usize) {
        if depth > 8 {
            return;
        }
        for (offset, fragment) in split_top_level(text) {
            let trimmed = fragment.trim();
            if trimmed.is_empty() {
                continue;
            }
            let fragment_rows = rows + text[..offset].matches('\n').count();
            let buffer = format!("fn a(){{[{fragment}];}}");
            let mut parser = tree_sitter::Parser::new();
            if parser.set_language(&tree_sitter_rust::LANGUAGE.into()).is_err() {
                return;
            }
            let Some(parsed) = parser.parse(&buffer, None) else { continue };
            if !parsed.root_node().has_error() {
                if let Some(list) = Self::find_kind(parsed.root_node(), "array_expression", 7) {
                    let mut cursor = list.walk();
                    let children: Vec<Node> = list.named_children(&mut cursor).collect();
                    for child in children {
                        self.visit_body_for_calls(child, buffer.as_bytes(), fragment_rows, anchor, Some(reason));
                    }
                }
                continue;
            }
            let lead = fragment.len() - fragment.trim_start().len();
            let open = trimmed.chars().next().unwrap_or(' ');
            let close = trimmed.chars().last().unwrap_or(' ');
            // a leading closed group followed by more tokens (`{ … } pat = expr` between
            // two `tokio::select!` arms without a comma): the group and the rest are salvaged separately
            let group_end = matches!(open, '(' | '[' | '{').then(|| closing_group(trimmed)).flatten();
            if let Some(end) = group_end.filter(|e| *e + 1 < trimmed.len()) {
                let inner = &trimmed[1..end];
                let inner_rows = fragment_rows + fragment[..lead + 1].matches('\n').count();
                self.salvage_macro_fragments(inner, inner_rows, anchor, reason, depth + 1);
                let rest = &trimmed[end + 1..];
                let rest_rows = fragment_rows + fragment[..lead + end + 1].matches('\n').count();
                self.salvage_macro_fragments(rest, rest_rows, anchor, reason, depth + 1);
                continue;
            }
            // `pat = expr` (a `select!` arm head): the expression on the right
            if let Some(eq) = top_level_assignment(trimmed) {
                let rhs = &trimmed[eq + 1..];
                let rhs_rows = fragment_rows + fragment[..lead + eq + 1].matches('\n').count();
                self.salvage_macro_fragments(rhs, rhs_rows, anchor, reason, depth + 1);
                continue;
            }
            if matches!((open, close), ('(', ')') | ('[', ']') | ('{', '}')) && trimmed.len() >= 2 {
                let inner = &trimmed[1..trimmed.len() - 1];
                let inner_rows = fragment_rows + fragment[..lead + 1].matches('\n').count();
                self.salvage_macro_fragments(inner, inner_rows, anchor, reason, depth + 1);
            }
        }
    }

    /// names bound by patterns (closure parameters, `let`, `for`, `if let`, match arms) in a
    /// macro argument.
    fn bound_names(node: Node, source: &[u8], out: &mut std::collections::HashSet<String>) {
        let pattern = match node.kind() {
            "parameter" | "let_declaration" | "for_expression" | "let_condition" => node.child_by_field_name("pattern"),
            "closure_parameters" | "match_pattern" => Some(node),
            _ => None,
        };
        if let Some(pattern) = pattern {
            let text = pattern.utf8_text(source).unwrap_or("");
            out.extend(text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|t| !t.is_empty()).map(str::to_owned));
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            Self::bound_names(child, source, out);
        }
    }

    /// a `macro_rules!` definition as a declaration with, per rule, the arity of a flat
    /// `$x:frag, …` matcher, the arguments bound to an `expr`/`block`/`stmt` fragment used in the transcriber outside
    /// nested macro invocations, whether the transcriber has `use`/`mod`, and the item names it declares literally.
    fn record_macro_rules(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let mut exported = false;
        let mut prev = node.prev_named_sibling();
        while let Some(p) = prev {
            match p.kind() {
                "attribute_item" => exported |= self.node_text(p).contains("macro_export"),
                "line_comment" | "block_comment" => {}
                _ => break,
            }
            prev = p.prev_named_sibling();
        }
        let mut rules = Vec::new();
        let mut cursor = node.walk();
        for rule in node.named_children(&mut cursor).filter(|c| c.kind() == "macro_rule") {
            let (Some(left), Some(right)) = (rule.child_by_field_name("left"), rule.child_by_field_name("right")) else { continue };
            let mut frags = Vec::new();
            let mut flat = true;
            let mut c = left.walk();
            for k in left.children(&mut c) {
                match k.kind() {
                    "token_binding_pattern" => {
                        let var = k.child_by_field_name("name").map(|n| self.node_text(n)).unwrap_or_default();
                        let frag = k.child_by_field_name("type").map(|n| self.node_text(n)).unwrap_or_default();
                        frags.push((var, frag));
                    }
                    "(" | ")" | "[" | "]" | "{" | "}" | "," => {}
                    _ => flat = false,
                }
            }
            let mut leaves = Vec::new();
            Self::transcriber_leaves(right, self.source, false, &mut leaves);
            let expr_args: Vec<usize> = frags
                .iter()
                .enumerate()
                .filter(|(_, (var, frag))| matches!(frag.as_str(), "expr" | "block" | "stmt") && leaves.iter().any(|(t, nested)| t == var && !nested))
                .map(|(i, _)| i)
                .collect();
            let blocked = leaves.iter().any(|(t, _)| t == "use" || t == "mod");
            let declared: Vec<&String> = leaves
                .windows(2)
                .filter(|w| matches!(w[0].0.as_str(), "fn" | "struct" | "enum" | "union" | "trait" | "type" | "const" | "static") && !w[1].0.starts_with('$'))
                .map(|w| &w[1].0)
                .collect();
            // the matcher (None: not decidable) and the `expr`/`block` metavariables the
            // transcriber uses outside nested macro invocations (also inside repetitions)
            let matcher = self.matcher_elements(left);
            let mut eval_vars: Vec<String> = Vec::new();
            if let Some(m) = &matcher {
                Self::eval_vars(m, &leaves, &mut eval_vars);
            }
            // the transcriber, for the declarative expansion
            let transcriber = self.transcriber_elements(right);
            // point 4b: macros the transcriber invokes in statement or item position
            let stmt_macros = Self::statement_macros(&leaves);
            rules.push(serde_json::json!({
                "arity": flat.then_some(frags.len()), "exprArgs": expr_args, "blocked": blocked, "declared": declared,
                "matcher": matcher, "evalVars": eval_vars, "transcriber": transcriber, "stmtMacros": stmt_macros,
            }));
        }
        self.declarations.push(
            serde_json::json!({
                "kind": "macro_rules",
                "name": self.node_text(name),
                "scope": self.lexical_scope(node),
                "owner": null,
                "lineStart": node.start_position().row + 1,
                "lineEnd": node.end_position().row + 1,
                "visibility": if exported { "pub" } else { "private" },
                "exported": exported,
                "rules": rules,
            })
            .to_string(),
        );
    }

    /// the elements of a matcher (`token_tree_pattern` or the inside of a
    /// `token_repetition_pattern`): `{"l": token}`, `{"v": "$x", "f": frag}`, `{"r": [elements], "s": sep, "o": op}`.
    /// None when it has a nested group, a nested repetition or a bare metavariable (not decided).
    fn matcher_elements(&self, node: Node) -> Option<Vec<serde_json::Value>> {
        let mut cursor = node.walk();
        let kids: Vec<Node> = node.children(&mut cursor).collect();
        if kids.len() < 2 {
            return None;
        }
        let mut out = Vec::new();
        for k in &kids[1..kids.len() - 1] {
            match k.kind() {
                "token_binding_pattern" => {
                    let var = k.child_by_field_name("name").map(|n| self.node_text(n))?;
                    let frag = k.child_by_field_name("type").map(|n| self.node_text(n))?;
                    out.push(serde_json::json!({"v": var, "f": frag}));
                }
                "token_repetition_pattern" => {
                    let mut c = k.walk();
                    let parts: Vec<Node> = k.children(&mut c).collect();
                    let close = parts.iter().rposition(|p| p.kind() == ")")?;
                    if parts.len() < 3 || parts[0].kind() != "$" || parts[1].kind() != "(" || close + 1 >= parts.len() {
                        return None;
                    }
                    let mut inner = Vec::new();
                    for p in &parts[2..close] {
                        match p.kind() {
                            "token_binding_pattern" => {
                                let var = p.child_by_field_name("name").map(|n| self.node_text(n))?;
                                let frag = p.child_by_field_name("type").map(|n| self.node_text(n))?;
                                inner.push(serde_json::json!({"v": var, "f": frag}));
                            }
                            "token_repetition_pattern" | "token_tree_pattern" | "metavariable" => return None,
                            _ => inner.push(serde_json::json!({"l": self.node_text(*p)})),
                        }
                    }
                    let last = *parts.last()?;
                    let op = self.node_text(last);
                    // the separator is the text between `)` and the operator (the grammar's separator token is
                    // not always a child of its own)
                    let between = std::str::from_utf8(self.source.get(parts[close].end_byte()..last.start_byte())?).ok()?.trim();
                    let sep = (!between.is_empty()).then(|| between.to_owned());
                    if sep.as_deref().is_some_and(|s| s.chars().any(char::is_whitespace)) {
                        return None;
                    }
                    if !matches!(op.as_str(), "*" | "+" | "?") {
                        return None;
                    }
                    out.push(serde_json::json!({"r": inner, "s": sep, "o": op}));
                }
                "token_tree_pattern" | "metavariable" => return None,
                _ => out.push(serde_json::json!({"l": self.node_text(*k)})),
            }
        }
        Some(out)
    }

    /// the `expr`/`block` metavariables of `matcher` the transcriber uses outside nested
    /// macro invocations.
    fn eval_vars(matcher: &[serde_json::Value], leaves: &[(String, bool)], out: &mut Vec<String>) {
        for e in matcher {
            if let Some(inner) = e["r"].as_array() {
                Self::eval_vars(inner, leaves, out);
            } else if let (Some(var), Some(frag)) = (e["v"].as_str(), e["f"].as_str()) {
                if matches!(frag, "expr" | "block") && leaves.iter().any(|(t, nested)| t == var && !nested) && !out.iter().any(|v| v == var) {
                    out.push(var.to_owned());
                }
            }
        }
    }

    /// the shape of an item-level invocation's token tree
    /// (`crate::expand::token_tree_shape`: top-level tokens, their lines, the extents of `expr` fragments).
    fn invocation_shape(&self, node: Node) -> (serde_json::Value, Vec<(usize, usize)>) {
        let mut cursor = node.walk();
        let Some(tree) = node.children(&mut cursor).find(|c| c.kind() == "token_tree") else { return (serde_json::Value::Null, Vec::new()) };
        crate::expand::token_tree_shape(tree, self.source)
    }

    /// a transcriber as source text segments (`{"t": text}`), metavariables (`{"v": "$x"}`)
    /// and repetitions without nested repetitions (`{"r": [elements], "s": separator, "o": op}`); None over 16 KiB.
    fn transcriber_elements(&self, node: Node) -> Option<Vec<serde_json::Value>> {
        let mut cursor = node.walk();
        let kids: Vec<Node> = node.children(&mut cursor).collect();
        if kids.len() < 2 || node.end_byte() - node.start_byte() > 16 * 1024 {
            return None;
        }
        let (from, to) = (kids[0].end_byte(), kids[kids.len() - 1].start_byte());
        self.segments(node, from, to, false)
    }

    fn segments(&self, node: Node, from: usize, to: usize, inner: bool) -> Option<Vec<serde_json::Value>> {
        let mut out = Vec::new();
        let mut pos = from;
        self.special_nodes(node, from, to, inner, &mut pos, &mut out)?;
        if pos < to {
            out.push(serde_json::json!({"t": std::str::from_utf8(&self.source[pos..to]).ok()?}));
        }
        Some(out)
    }

    fn special_nodes(&self, node: Node, from: usize, to: usize, inner: bool, pos: &mut usize, out: &mut Vec<serde_json::Value>) -> Option<()> {
        let mut cursor = node.walk();
        let kids: Vec<Node> = node.children(&mut cursor).collect();
        for child in kids {
            if child.end_byte() <= from || child.start_byte() >= to {
                continue;
            }
            match child.kind() {
                "metavariable" | "token_repetition" => {
                    if *pos < child.start_byte() {
                        out.push(serde_json::json!({"t": std::str::from_utf8(&self.source[*pos..child.start_byte()]).ok()?}));
                    }
                    if child.kind() == "metavariable" {
                        out.push(serde_json::json!({"v": self.node_text(child)}));
                    } else {
                        if inner {
                            return None;
                        }
                        let mut c = child.walk();
                        let parts: Vec<Node> = child.children(&mut c).collect();
                        let close = parts.iter().rposition(|p| p.kind() == ")")?;
                        if parts.len() < 3 || parts[0].kind() != "$" || parts[1].kind() != "(" || close + 1 >= parts.len() {
                            return None;
                        }
                        let elements = self.segments(child, parts[1].end_byte(), parts[close].start_byte(), true)?;
                        let last = *parts.last()?;
                        let op = self.node_text(last);
                        let between = std::str::from_utf8(self.source.get(parts[close].end_byte()..last.start_byte())?).ok()?.trim();
                        if !matches!(op.as_str(), "*" | "+" | "?") || between.chars().any(char::is_whitespace) {
                            return None;
                        }
                        let sep = (!between.is_empty()).then(|| between.to_owned());
                        out.push(serde_json::json!({"r": elements, "s": sep, "o": op}));
                    }
                    *pos = child.end_byte();
                }
                _ if child.child_count() > 0 => self.special_nodes(child, from, to, inner, pos, out)?,
                _ => {}
            }
        }
        Some(())
    }

    /// the leaf tokens of a transcriber (`$x` as one token) and whether each is inside a
    /// nested macro invocation (`name ! ( … )`).
    /// point 4b: the names of the macros a transcriber (its leaves) invokes, outside the
    /// arguments of nested invocations, in statement or item position: `[a::]name!` followed by a group, at the start
    /// of the transcriber, after `;`, after the `{` or `}` of a group, or at the start of a repetition `$(`. A keyword
    /// before `!` (`return !(x)`) is no invocation; a metavariable name (`$m!`) is kept as written.
    fn statement_macros(leaves: &[(String, bool)]) -> Vec<String> {
        const KEYWORDS: &[&str] = &[
            "as", "async", "await", "box", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if",
            "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "union", "unsafe", "use", "where", "while", "yield",
        ];
        // every leaf (the group of an invocation is nested: its delimiters too), the candidates outside nested groups
        let toks: Vec<&str> = leaves.iter().map(|(t, _)| t.as_str()).collect();
        let word = |t: &str| t.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$') && t.chars().skip(1).all(|c| c.is_alphanumeric() || c == '_');
        let mut out: Vec<String> = Vec::new();
        for i in 1..toks.len().saturating_sub(1) {
            if leaves[i].1 || toks[i] != "!" || !matches!(toks[i + 1], "(" | "[" | "{") || !word(toks[i - 1]) || toks[i - 1] == "$" || KEYWORDS.contains(&toks[i - 1]) {
                continue;
            }
            let mut j = i - 1;
            while j >= 2 && toks[j - 1] == "::" && word(toks[j - 2]) {
                j -= 2;
            }
            // `j - 1 == 0`: right after the transcriber's own delimiter
            let statement = j <= 1 || matches!(toks[j - 1], ";" | "{" | "}" | "$(");
            if statement && !out.iter().any(|n| n == toks[i - 1]) {
                out.push(toks[i - 1].to_owned());
            }
        }
        out
    }

    fn transcriber_leaves(node: Node, source: &[u8], nested: bool, out: &mut Vec<(String, bool)>) {
        let mut cursor = node.walk();
        let kids: Vec<Node> = node.children(&mut cursor).collect();
        for (i, k) in kids.iter().enumerate() {
            let inner = nested
                || (k.kind() == "token_tree" && i >= 2 && kids[i - 1].utf8_text(source).ok() == Some("!") && kids[i - 2].kind() == "identifier");
            if k.child_count() == 0 || k.kind() == "metavariable" {
                let t = k.utf8_text(source).unwrap_or("").to_owned();
                if let Some(last) = out.last_mut().filter(|(l, _)| l == "$") {
                    last.0.push_str(&t);
                } else {
                    out.push((t, nested));
                }
            } else {
                Self::transcriber_leaves(*k, source, inner, out);
            }
        }
    }

    fn find_kind<'t>(node: Node<'t>, kind: &str, start: usize) -> Option<Node<'t>> {
        if node.kind() == kind && node.start_byte() == start {
            return Some(node);
        }
        let mut cursor = node.walk();
        let found = node.children(&mut cursor).find_map(|c| Self::find_kind(c, kind, start));
        found
    }

    /// Detect `Self::method_name` used as a value (method reference / function
    /// pointer), e.g. `.filter_map(Self::parse_kind_str)`. Recorded as a
    /// `function_reference` site, kept by the mapper only for proven methods.
    fn visit_method_reference(&mut self, node: Node, src: &[u8], rows: usize) {
        let caller = match &self.current_function {
            Some(name) => name.clone(),
            None => return,
        };
        let Some(path) = node.child_by_field_name("path") else { return };
        if text(src, path) != "Self" {
            return;
        }
        let Some(name) = node.child_by_field_name("name") else { return };
        let method_name = text(src, name);
        if method_name.is_empty() {
            return;
        }
        // The function part of a call expression is handled as a call, also with a turbofish
        // (`Self::m::<T>(…)`, the path inside a `generic_function`).
        let mut function = node;
        if let Some(generic) = node.parent().filter(|p| p.kind() == "generic_function") {
            if generic.child_by_field_name("function").is_some_and(|f| f.id() == node.id()) {
                function = generic;
            }
        }
        if let Some(parent) = function.parent() {
            if parent.kind() == "call_expression"
                && parent.child_by_field_name("function").is_some_and(|f| f.id() == function.id())
            {
                return;
            }
        }
        let call = CallRelation::new(caller, method_name, node.start_position().row + 1 + rows);
        self.calls.push(annotate(call, "function_reference"));
    }

    /// Extract type references from a function/method's parameter and return type annotations.
    fn extract_type_refs_from_function(&mut self, name: &str, node: Node) {
        let line = node.start_position().row + 1;
        // Generic parameters in scope: the function's and its impl/trait owner's.
        let mut generics = self.owner_generics.clone();
        generics.extend(self.type_params(node));

        if let Some(params_node) = node.child_by_field_name("parameters") {
            let mut cursor = params_node.walk();
            for child in params_node.children(&mut cursor) {
                if child.kind() == "parameter" {
                    if let Some(type_node) = child.child_by_field_name("type") {
                        for type_name in self.extract_type_names(type_node, &generics) {
                            self.type_references.push(TypeReference::new(
                                name.to_string(),
                                type_name,
                                line,
                            ));
                        }
                    }
                }
            }
        }

        if let Some(return_type_node) = node.child_by_field_name("return_type") {
            for type_name in self.extract_type_names(return_type_node, &generics) {
                self.type_references
                    .push(TypeReference::new(name.to_string(), type_name, line));
            }
        }
    }

    /// Names of the type parameters declared by `node` (`<T, U: Bound>`).
    fn type_params(&self, node: Node) -> Vec<String> {
        let Some(params) = node.child_by_field_name("type_parameters") else { return Vec::new() };
        let mut cursor = params.walk();
        let names = params
            .named_children(&mut cursor)
            .filter(|p| p.kind() == "type_parameter")
            .filter_map(|p| p.child_by_field_name("name").map(|n| self.node_text(n)))
            .collect();
        names
    }

    /// `Name` for `Name` or `Name<…>`; None for qualified or other type forms.
    fn unqualified_type_name(&self, node: Node) -> Option<String> {
        match node.kind() {
            "type_identifier" => Some(self.node_text(node)),
            "generic_type" => node.child_by_field_name("type").filter(|t| t.kind() == "type_identifier").map(|t| self.node_text(t)),
            _ => None,
        }
    }

    /// Extract user-defined type names from a Rust type annotation node
    ///: unqualified names that are neither builtin nor
    /// generic parameters in scope, and qualified paths as their full text
    /// (never reduced to the last segment). Parenthesized `Fn(A) -> B` sugar,
    /// lifetimes, primitives and `?Sized` bounds are not type references.
    fn extract_type_names(&self, type_node: Node, generics: &[String]) -> Vec<String> {
        let mut names = Vec::new();
        match type_node.kind() {
            "type_identifier" => {
                let name = self.node_text(type_node);
                if !Self::is_builtin_rust_type(&name) && !generics.contains(&name) {
                    names.push(name);
                }
            }
            "scoped_type_identifier" => {
                let last = type_node.child_by_field_name("name").map(|n| self.node_text(n)).unwrap_or_default();
                if !Self::is_builtin_rust_type(&last) {
                    names.push(self.node_text(type_node));
                }
            }
            "generic_type" => {
                if let Some(base) = type_node.child_by_field_name("type") {
                    names.extend(self.extract_type_names(base, generics));
                }
                if let Some(arguments) = type_node.child_by_field_name("type_arguments") {
                    names.extend(self.extract_type_names(arguments, generics));
                }
            }
            "type_arguments" | "tuple_type" | "bounded_type" => {
                let mut cursor = type_node.walk();
                for child in type_node.named_children(&mut cursor) {
                    names.extend(self.extract_type_names(child, generics));
                }
            }
            "type_binding" => {
                if let Some(inner) = type_node.child_by_field_name("type") {
                    names.extend(self.extract_type_names(inner, generics));
                }
            }
            "reference_type" | "pointer_type" | "slice_type" => {
                if let Some(inner) = type_node.child_by_field_name("type") {
                    names.extend(self.extract_type_names(inner, generics));
                }
            }
            "array_type" => {
                if let Some(inner) = type_node.child_by_field_name("element") {
                    names.extend(self.extract_type_names(inner, generics));
                }
            }
            "abstract_type" | "dynamic_type" => {
                if let Some(bound) = type_node.child_by_field_name("trait") {
                    names.extend(self.extract_type_names(bound, generics));
                }
            }
            _ => {}
        }
        names
    }

    /// Returns true for Rust primitive and standard-library types that are
    /// not user-defined and therefore uninteresting as type references.
    fn is_builtin_rust_type(name: &str) -> bool {
        matches!(
            name,
            "i8" | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "str"
                | "String"
                | "Vec"
                | "Option"
                | "Result"
                | "Box"
                | "Rc"
                | "Arc"
                | "HashMap"
                | "HashSet"
                | "BTreeMap"
                | "BTreeSet"
                | "Cow"
                | "PhantomData"
                | "Cell"
                | "RefCell"
                | "Mutex"
                | "RwLock"
                | "Self"
        )
    }

    /// Visit a mod declaration (`mod foo;`)
    ///
    /// Skips inline mods (`mod foo { ... }`) since they don't reference external files.
    /// Uses `importer: "mod_declaration"` as a marker to distinguish from `use` imports.
    fn visit_mod(&mut self, node: Node) {
        // Skip inline mods — they have a body (declaration_list child)
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "declaration_list" {
                if let Some(name) = node.child_by_field_name("name") {
                    let scope = self.lexical_scope(node);
                    let name = self.node_text(name);
                    self.inline_modules.push(if scope.is_empty() { name } else { format!("{scope}::{name}") });
                }
                return;
            }
        }

        // `#[path = …]` (also inside `cfg_attr`) moves the module
        // file; such declarations are marked and never resolved by file name.
        let mut path_attribute = false;
        // the literal of a plain `#[path = "…"]` (never of `cfg_attr`)
        let mut path_value: Option<String> = None;
        let mut previous = node.prev_sibling();
        while let Some(attribute) = previous.filter(|p| p.kind() == "attribute_item") {
            let text = self.node_text(attribute);
            path_attribute |= text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|t| t == "path") && text.contains('=');
            let squashed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            if let Some(value) = squashed.strip_prefix("#[path=\"").and_then(|r| r.strip_suffix("\"]")) {
                if !value.is_empty() && !value.contains('"') {
                    path_value = Some(value.to_owned());
                }
            }
            previous = attribute.prev_sibling();
        }
        // Extract module name
        if let Some(name_node) = node.child_by_field_name("name") {
            let module_name = self.node_text(name_node);
            let import = ImportRelation {
                // A declaration inside an inline module or function is not a file
                // child of this file (`mod a { mod b; }` is a/b.rs).
                importer: if path_attribute {
                    match (&path_value, self.lexical_scope(node).is_empty()) {
                        (Some(value), true) => format!("mod_declaration_path_attribute={value}"),
                        _ => "mod_declaration_path_attribute".to_owned(),
                    }
                } else if !self.lexical_scope(node).is_empty() {
                    "mod_declaration_nested".to_owned()
                } else {
                    "mod_declaration".to_owned()
                },
                imported: module_name,
                symbols: Vec::new(),
                is_wildcard: false,
                alias: None,
            };
            self.imports.push(import);
        }
    }
}


/// (byte offset, text) of the parts of `text` between top-level `,` `;` `:` (not `::`) and
/// `=>`, outside `()[]{}` and string/char literals.
fn split_top_level(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let (mut depth, mut start, mut i) = (0i32, 0usize, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            // a char literal ('a', '\n'), not a lifetime ('a)
            b'\'' if bytes.get(i + 2) == Some(&b'\'') || (bytes.get(i + 1) == Some(&b'\\') && bytes.get(i + 3) == Some(&b'\'')) => {
                i += if bytes.get(i + 1) == Some(&b'\\') { 3 } else { 2 };
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' | b';' if depth == 0 => {
                parts.push((start, &text[start..i]));
                start = i + 1;
            }
            b':' if depth == 0 && bytes.get(i + 1) != Some(&b':') && (i == 0 || bytes[i - 1] != b':') => {
                parts.push((start, &text[start..i]));
                start = i + 1;
            }
            b'=' if depth == 0 && bytes.get(i + 1) == Some(&b'>') => {
                parts.push((start, &text[start..i]));
                start = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push((start, &text[start..]));
    parts
}

/// the byte index of the bracket closing the group `text` starts with (strings and char
/// literals skipped), if any.
fn closing_group(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut depth, mut i) = (0i32, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'\'' if bytes.get(i + 2) == Some(&b'\'') || (bytes.get(i + 1) == Some(&b'\\') && bytes.get(i + 3) == Some(&b'\'')) => {
                i += if bytes.get(i + 1) == Some(&b'\\') { 3 } else { 2 };
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// the byte index of a top-level `=` that is an assignment (not `==`, `<=`, `>=`, `!=`,
/// `=>`, compound operators).
fn top_level_assignment(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { bytes[i - 1] } else { b' ' };
                let next = bytes.get(i + 1).copied().unwrap_or(b' ');
                if next != b'=' && next != b'>' && !b"=<>!+-*/%&|^".contains(&prev) {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

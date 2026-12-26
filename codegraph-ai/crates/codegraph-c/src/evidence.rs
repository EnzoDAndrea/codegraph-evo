// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! C evidence from original source bytes.
use codegraph::{CodeGraph, EdgeType, NodeId, PropertyMap};
use codegraph_parser_api::{CodeIR, FunctionEntity, ParserError};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use tree_sitter::Node;
struct Function {
    start: usize,
    end: usize,
    uncertain: bool,
    /// uncertain for a reason other than a preprocessor branch (parse error, nested owner)
    structural: bool,
    /// a parse error in the header of the definition (its body may hold others)
    header: bool,
    /// uncertain only because of parse errors, the first of which starts here: a call
    /// ending before it was read as in an error-free parse (tree-sitter reads left to right)
    error_from: Option<usize>,
    locals: HashSet<String>,
    /// the branches around the definition (include guard excluded)
    branches: Vec<BranchKey>,
}
/// the conditions selecting a preprocessor branch (key): (normalized condition, taken)
/// from the `#if` of its group to the branch itself.
type BranchKey = Vec<(String, bool)>;
struct Site {
    owner: Option<usize>,
    name: String,
    binding: Option<String>,
    reason: Option<&'static str>,
    /// the reason of the site's context ignoring preprocessor branches
    unconditional_reason: Option<&'static str>,
    /// the branches around the site, outermost first (include guard excluded)
    branches: Vec<BranchKey>,
    start: usize,
    end: usize,
    line: usize,
    column: usize,
    end_line: usize,
    end_column: usize,
}
pub(crate) struct Evidence {
    functions: Vec<Function>,
    sites: Vec<Site>,
    macros: HashSet<String>,
    objects: HashSet<String>,
    /// the start and the branches of each file-scope prototype
    prototypes: HashMap<String, Vec<(usize, Vec<BranchKey>)>>,
    pub partial: bool,
    /// every `#include "…"` with its branches
    includes: Vec<(String, Vec<BranchKey>)>,
    /// the branches of each file-scope prototype, by name
    prototype_branches: std::collections::BTreeMap<String, Vec<Vec<BranchKey>>>,
    /// file-scope typedefs and prototypes, mapped after the in-file resolution
    pub declarations: Vec<crate::declarations::Declaration>,
}
fn text(n: Node<'_>, s: &[u8]) -> String {
    n.utf8_text(s).unwrap_or("").to_owned()
}
fn declared(n: Node<'_>, s: &[u8]) -> Option<String> {
    if let Some(d) = n.child_by_field_name("declarator") {
        return declared(d, s);
    }
    if n.kind() == "identifier" {
        return Some(text(n, s));
    }
    if matches!(
        n.kind(),
        "parenthesized_declarator"
            | "pointer_declarator"
            | "array_declarator"
            | "function_declarator"
    ) {
        let mut c = n.walk();
        let r = n.named_children(&mut c).find_map(|n| declared(n, s));
        return r;
    }
    None
}
fn binding(n: Node<'_>, s: &[u8]) -> Option<String> {
    match n.kind() {
        "identifier" => Some(text(n, s)),
        "parenthesized_expression" if n.named_child_count() == 1 => binding(n.named_child(0)?, s),
        _ => None,
    }
}
/// the first byte of an error or missing node inside `n`.
fn first_error(n: Node<'_>) -> Option<usize> {
    if n.is_error() || n.is_missing() {
        return Some(n.start_byte());
    }
    if !n.has_error() {
        return None;
    }
    let mut c = n.walk();
    let children: Vec<Node> = n.children(&mut c).collect();
    children.into_iter().filter_map(first_error).min()
}
/// An error in the call, or around it up to the statement it is in.
fn broken_call(n: Node<'_>) -> bool {
    if n.has_error() {
        return true;
    }
    let mut p = n.parent();
    while let Some(x) = p {
        if x.is_error() {
            return true;
        }
        if x.kind().ends_with("_statement") || x.kind() == "function_definition" {
            return false;
        }
        p = x.parent();
    }
    false
}
/// The definition is in a branch of the preprocessor (the guard of a header is none).
fn conditional(n: Node<'_>, s: &[u8]) -> bool {
    !branches(n, s).is_empty()
}
fn prototype(n: Node<'_>) -> bool {
    if n.kind() == "function_declarator" {
        return n
            .child_by_field_name("declarator")
            .is_some_and(|d| d.kind() == "identifier");
    }
    if n.kind() == "pointer_declarator" {
        return n.child_by_field_name("declarator").is_some_and(prototype);
    }
    false
}
fn names(n: Node<'_>, s: &[u8], out: &mut HashSet<String>) {
    if n.kind() == "function_definition" {
        return;
    }
    if matches!(
        n.kind(),
        "declaration" | "parameter_declaration" | "init_declarator" | "type_definition"
    ) {
        let mut c = n.walk();
        for d in n.children_by_field_name("declarator", &mut c) {
            if let Some(name) = declared(d, s) {
                out.insert(name);
            }
        }
    }
    let mut c = n.walk();
    for x in n.named_children(&mut c) {
        names(x, s, out)
    }
}
fn context(n: Node<'_>, branches: bool) -> Option<&'static str> {
    let mut p = n.parent();
    let mut array = false;
    let mut complex = false;
    while let Some(x) = p {
        if x.kind() == "function_definition" {
            break;
        }
        if matches!(x.kind(), "array_declarator" | "abstract_array_declarator") {
            array = true
        }
        if matches!(
            x.kind(),
            "pointer_declarator"
                | "abstract_pointer_declarator"
                | "function_declarator"
                | "abstract_function_declarator"
        ) {
            complex = true
        }
        if x.kind() == "sizeof_expression"
            && !(array && !complex && x.child_by_field_name("type").is_some())
        {
            return Some("sizeof_evaluation_unproven");
        }
        if matches!(
            x.kind(),
            "alignof_expression" | "generic_expression" | "generic_selection"
        ) {
            return Some("unevaluated_or_generic_context");
        }
        if branches
            && (x.kind().starts_with("preproc_if") || matches!(x.kind(), "preproc_else" | "preproc_elif"))
        {
            return Some("conditional_context");
        }
        p = x.parent();
    }
    None
}
fn is_branch(kind: &str) -> bool {
    matches!(kind, "preproc_if" | "preproc_ifdef" | "preproc_elif" | "preproc_elifdef" | "preproc_else")
}
/// the selecting condition of an `#if`/`#ifdef`/`#elif` node: normalized text and whether the
/// branch is taken when it holds (`#ifndef X` is `defined(X)` not taken), as for C++.
fn condition(p: Node<'_>, s: &[u8]) -> (String, bool) {
    if let Some(c) = p.child_by_field_name("condition") {
        let mut written = text(c, s).split_whitespace().collect::<Vec<_>>().join(" ");
        // (`#if (A || B)` is `#if A || B`)
        while let Some(inner) = written.strip_prefix('(').and_then(|w| w.strip_suffix(')')) {
            let mut depth = 0i32;
            if inner.chars().any(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                depth < 0
            }) {
                break;
            }
            written = inner.trim().to_owned();
        }
        return (written, true);
    }
    let name = p.child_by_field_name("name").map(|n| text(n, s)).unwrap_or_default();
    let directive = p.child(0).map(|d| text(d, s)).unwrap_or_default();
    (format!("defined({name})"), !directive.contains("ndef"))
}
fn branch_key(p: Node<'_>, s: &[u8]) -> BranchKey {
    let mut previous = Vec::new();
    let mut child = p;
    while let Some(parent) = child.parent() {
        let is_alternative = parent.child_by_field_name("alternative").is_some_and(|a| a.id() == child.id());
        if !is_alternative || !is_branch(parent.kind()) {
            break;
        }
        let (c, taken) = condition(parent, s);
        previous.push((c, !taken));
        child = parent;
    }
    previous.reverse();
    if p.kind() != "preproc_else" {
        previous.push(condition(p, s));
    }
    previous
}
/// `#ifndef G` at file level, without alternative, whose first element is `#define G`.
fn include_guard(p: Node<'_>, s: &[u8]) -> bool {
    if p.kind() != "preproc_ifdef"
        || p.parent().is_none_or(|x| x.kind() != "translation_unit")
        || p.child_by_field_name("alternative").is_some()
        || !p.child(0).is_some_and(|d| text(d, s).contains("ndef"))
    {
        return false;
    }
    let Some(name) = p.child_by_field_name("name") else { return false };
    let mut c = p.walk();
    let first = p.named_children(&mut c).find(|x| x.id() != name.id() && x.kind() != "comment");
    first.is_some_and(|d| {
        d.kind() == "preproc_def" && d.child_by_field_name("name").is_some_and(|g| text(g, s) == text(name, s))
    })
}
/// the branches holding `n` (in a branch node's own part, not its alternative), outermost first.
fn branches(n: Node<'_>, s: &[u8]) -> Vec<BranchKey> {
    let mut out = Vec::new();
    let mut child = n;
    let mut parent = n.parent();
    while let Some(p) = parent {
        if is_branch(p.kind())
            && p.child_by_field_name("alternative").is_none_or(|a| a.id() != child.id())
            && !include_guard(p, s)
        {
            out.push(branch_key(p, s));
        }
        child = p;
        parent = p.parent();
    }
    out.reverse();
    out
}
/// Two branches of one `#if` group, or on one condition, that no configuration takes together.
fn excludes(a: &BranchKey, b: &BranchKey) -> bool {
    a.iter().any(|(c, taken)| b.iter().any(|(other, x)| other == c && x != taken))
}
fn include_name(n: Node<'_>, s: &[u8]) -> Option<String> {
    let path = n.child_by_field_name("path")?;
    (path.kind() == "string_literal").then(|| text(path, s).trim_matches('"').to_owned()).filter(|p| !p.is_empty())
}
fn branches_json(branches: &[BranchKey]) -> serde_json::Value {
    serde_json::json!(branches
        .iter()
        .map(|key| key.iter().map(|(c, taken)| serde_json::json!([c, taken])).collect::<Vec<_>>())
        .collect::<Vec<_>>())
}
impl Evidence {
    pub fn extract(source: &str, path: &Path, ir: &mut CodeIR) -> Result<Self, ParserError> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_c::LANGUAGE.into())
            .map_err(|e| ParserError::ParseError(path.to_owned(), e.to_string()))?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| ParserError::ParseError(path.to_owned(), "Missing C tree".into()))?;
        // attributes in positions the grammar rejects are blanked (offsets and lines unchanged) when that
        // removes parse errors
        let attribute_free = codegraph_parser_api::cfamily_attributes::reparse_without_attributes(source, &tree, &mut parser);
        let (source, tree): (&str, _) = match &attribute_free {
            Some((text, tree)) => (text.as_str(), tree.clone()),
            None => (source, tree),
        };
        let macro_free = codegraph_parser_api::cfamily_attributes::reparse_without_macros(source, &tree, &mut parser);
        let (source, tree): (&str, _) = match &macro_free {
            Some((text, tree)) => (text.as_str(), tree.clone()),
            None => (source, tree),
        };
        let recovered = codegraph_parser_api::cfamily_recovery::reparse(source, &tree, &mut parser, false);
        let (source, tree): (&str, _) = match &recovered {
            Some((text, tree)) => (text.as_str(), tree.clone()),
            None => (source, tree),
        };
        let mut e = Self {
            functions: Vec::new(),
            sites: Vec::new(),
            macros: HashSet::new(),
            objects: HashSet::new(),
            prototypes: HashMap::new(),
            partial: tree.root_node().has_error(),
            includes: Vec::new(),
            prototype_branches: std::collections::BTreeMap::new(),
            declarations: crate::declarations::collect(tree.root_node(), source.as_bytes()),
        };
        let mut functions = Vec::new();
        e.scan(tree.root_node(), source.as_bytes(), None, &mut functions);
        // the functions the file's own macros define at file scope
        for made in codegraph_parser_api::cfamily_macro_functions::expanded(source, &codegraph_parser_api::cfamily_macro_functions::file_scope_uses(source), &mut parser) {
            let Some(expansion) = parser.parse(&made.text, None) else { continue };
            let mut visitor = crate::visitor::CVisitor::new(made.text.as_bytes());
            visitor.visit_node(expansion.root_node());
            let branches = tree.root_node().descendant_for_byte_range(made.start, made.start).map(|n| branches(n, source.as_bytes())).unwrap_or_default();
            // (`#if 0`)
            let never = branches.iter().flatten().any(|(condition, taken)| *taken && condition.trim().trim_start_matches("if").trim() == "0");
            let Some(mut function) = visitor.functions.into_iter().next().filter(|_| !never) else { continue };
            function.line_start = source[..made.start].matches('\n').count() + 1;
            function.line_end = source[..made.end].matches('\n').count() + 1;
            functions.push(function);
            e.functions.push(Function {
                start: made.start, end: made.end, uncertain: false, structural: false, header: false, error_from: None, locals: HashSet::new(), branches,
            });
        }
        ir.functions = functions;
        ir.calls.clear();
        Ok(e)
    }
    fn scan(
        &mut self,
        n: Node<'_>,
        s: &[u8],
        owner: Option<usize>,
        functions: &mut Vec<FunctionEntity>,
    ) {
        let mut current = owner;
        if n.kind() == "function_definition" {
            let mut v = crate::visitor::CVisitor::new(s);
            v.visit_node(n);
            if let Some(f) = v.functions.into_iter().next() {
                let mut locals = HashSet::new();
                let mut c = n.walk();
                for x in n.named_children(&mut c) {
                    names(x, s, &mut locals)
                }
                current = Some(functions.len());
                functions.push(f);
                // an error inside a body whose braces close it does not move the function
                let broken = n.has_error() && !codegraph_parser_api::cfamily_attributes::macro_header(n);
                let header = broken && {
                    let body = n.child_by_field_name("body").map(|b| b.id());
                    let mut c = n.walk();
                    let any = n.children(&mut c).any(|x| Some(x.id()) != body && (x.has_error() || x.is_error() || x.is_missing()));
                    any || body.is_none()
                };
                let broken = broken && (header || !n.child_by_field_name("body").is_some_and(|b| codegraph_parser_api::cfamily_attributes::body_ends_at_its_brace(b, s)));
                self.functions.push(Function {
                    start: n.start_byte(),
                    end: n.end_byte(),
                    // errors that are only convention/export macros of the header
                    uncertain: broken
                        || conditional(n, s)
                        || owner.is_some(),
                    structural: broken
                        || owner.is_some(),
                    header: owner.is_some() || header,
                    error_from: (broken
                        && !conditional(n, s)
                        && owner.is_none())
                    .then(|| first_error(n))
                    .flatten(),
                    locals,
                    branches: branches(n, s),
                });
            }
        }
        if matches!(
            n.kind(),
            "preproc_def" | "preproc_function_def" | "preproc_undef"
        ) {
            if let Some(name) = n.child_by_field_name("name") {
                self.macros.insert(text(name, s));
            }
        }
        if owner.is_none() && n.kind() == "declaration" {
            let mut c = n.walk();
            for d in n.children_by_field_name("declarator", &mut c) {
                if let Some(name) = declared(d, s) {
                    if prototype(d) {
                        // every file-scope prototype with its branches, for other files
                        self.prototype_branches.entry(name.clone()).or_default().push(branches(n, s));
                    }
                    if prototype(d) {
                        self.prototypes
                            .entry(name)
                            .or_default()
                            .push((n.start_byte(), branches(n, s)));
                    } else if !prototype(d) {
                        self.objects.insert(name);
                    }
                }
            }
        }
        if n.kind() == "preproc_include" {
            if let Some(name) = include_name(n, s) {
                self.includes.push((name, branches(n, s)));
            }
        }
        if n.kind() == "call_expression" {
            let target = n.child_by_field_name("function");
            self.sites.push(Site {
                owner: current,
                name: target.map(|x| text(x, s)).unwrap_or_default(),
                // (a call that itself holds an error may be something else)
                binding: target.and_then(|x| binding(x, s)).filter(|_| !broken_call(n)),
                reason: context(n, true),
                unconditional_reason: context(n, false),
                branches: branches(n, s),
                start: n.start_byte(),
                end: n.end_byte(),
                line: n.start_position().row + 1,
                column: n.start_position().column + 1,
                end_line: n.end_position().row + 1,
                end_column: n.end_position().column + 1,
            });
        }
        let mut c = n.walk();
        for x in n.named_children(&mut c) {
            self.scan(x, s, current, functions)
        }
    }
    /// The definitions of the file a site calls: one, or one per build configuration.
    fn resolve(&self, ir: &CodeIR, site: &Site) -> Result<Vec<usize>, &'static str> {
        // a call under `#if` of a function of the file that exists under the same conditions, or
        // under none, has one target in every configuration that compiles the line
        // (`#ifdef __cplusplus`: another language, with overloads)
        let foreign = site.branches.iter().flatten().any(|(c, taken)| *taken && c.contains("__cplusplus"));
        let branched = !foreign && site.unconditional_reason.is_none() && site.owner.is_some_and(|o| !self.functions[o].structural) && !site.branches.is_empty();
        if let Some(r) = site.reason.filter(|_| !branched) {
            return Err(r);
        }
        let Some(owner) = site.owner else {
            return Err("file_context");
        };
        let f = &self.functions[owner];
        // a call read before the first parse error of its function is certain
        if f.uncertain && !branched && !f.error_from.is_some_and(|first| site.end <= first) {
            return Err("uncertain_function_context");
        }
        let within = |branches: &[BranchKey]| branches.iter().all(|b| site.branches.contains(b));
        let open = |reason: &'static str| match site.reason {
            Some(r) => r,
            None if f.uncertain && branched => "uncertain_function_context",
            None => reason,
        };
        let name = site.binding.as_deref().ok_or(open("indirect_call"))?;
        if self.macros.contains(name) {
            return Err(open("macro_binding_unproven"));
        }
        if f.locals.contains(name) || self.objects.contains(name) {
            return Err(open("shadowed_binding"));
        }
        let candidates: Vec<_> = ir
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.name == name)
            .map(|(i, _)| i)
            .collect();
        // definitions in branches that exclude each other (`#if A … #elif B …`) are the targets
        // of the configurations that have them; the ones the site's own branches exclude are not
        let candidates: Vec<usize> = if candidates.len() > 1 {
            let kept: Vec<usize> = candidates.into_iter().filter(|c| !self.functions[*c].branches.iter().any(|b| site.branches.iter().any(|s| excludes(b, s)))).collect();
            let apart = kept.iter().enumerate().all(|(i, a)| kept[i + 1..].iter()
                .all(|b| self.functions[*a].branches.iter().any(|x| self.functions[*b].branches.iter().any(|y| excludes(x, y)))));
            if kept.is_empty() || !apart {
                return Err(open("ambiguous_definition"));
            }
            kept
        } else {
            candidates
        };
        if candidates.is_empty() {
            return Err(open("external_or_macro_unproven"));
        }
        let several = candidates.len() > 1;
        if candidates.iter().map(|c| &self.functions[*c]).any(|d| d.header || !several && !within(&d.branches)) {
            return Err(open("uncertain_target_context"));
        }
        if candidates.iter().any(|c| self.functions[*c].start > site.start)
            && !self
                .prototypes
                .get(name)
                .is_some_and(|p| p.iter().any(|(b, branches)| *b < site.start && (several || within(branches))))
        {
            return Err("declaration_not_visible");
        }
        Ok(candidates)
    }
    /// whether the site, ignoring the preprocessor branches around it, would be a direct call of a
    /// name neither defined nor shadowed in the file (`external_or_macro_unproven`).
    fn external_ignoring_branches(&self, ir: &CodeIR, site: &Site) -> bool {
        if site.unconditional_reason.is_some() {
            return false;
        }
        let Some(owner) = site.owner else { return false };
        if self.functions[owner].structural {
            return false;
        }
        let Some(name) = site.binding.as_deref() else { return false };
        !self.macros.contains(name)
            && !self.functions[owner].locals.contains(name)
            && !self.objects.contains(name)
            && !ir.functions.iter().any(|f| f.name == name)
    }
    pub(crate) fn reference_target(
        &self,
        ir: &CodeIR,
        reference: &codegraph_parser_api::CallRelation,
        line_start_byte: usize,
    ) -> Option<usize> {
        if !reference.caller.starts_with("vtable_")
            || self.macros.contains(&reference.callee)
            || self.objects.contains(&reference.callee)
        {
            return None;
        }
        let targets: Vec<_> = ir
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.name == reference.callee)
            .map(|(i, _)| i)
            .collect();
        if targets.len() != 1 {
            return None;
        }
        let target = targets[0];
        if self.functions[target].uncertain {
            return None;
        }
        if self.functions[target].end > line_start_byte
            && !self
                .prototypes
                .get(&reference.callee)
                .is_some_and(|p| p.iter().any(|(b, branches)| *b < line_start_byte && branches.is_empty()))
        {
            return None;
        }
        Some(target)
    }

    pub fn map(
        &self,
        ir: &CodeIR,
        g: &mut CodeGraph,
        path: &Path,
        file: NodeId,
        ids: &[NodeId],
    ) -> Result<(), ParserError> {
        if ids.len() != self.functions.len() {
            return Err(ParserError::GraphError(
                "C evidence/function cardinality mismatch".into(),
            ));
        }
        let mut unresolved: HashMap<NodeId, Vec<serde_json::Value>> = HashMap::new();
        for site in &self.sites {
            let caller = site.owner.map(|i| ids[i]).unwrap_or(file);
            let id = format!(
                "{}:{}:{}:{}:{}",
                path.display(),
                site.line,
                site.column,
                site.end_line,
                site.end_column
            );
            match self.resolve(ir,site) {
    Ok(targets)=>{for target in &targets {let mut p=PropertyMap::new().with("resolver","c_local_v1").with("resolved_by","c_local_v1").with("resolver_evidence_version",1i64).with("resolution_status","resolved_static").with("is_direct",true).with("binding",site.binding.clone().unwrap()).with("call_site_id",id.clone()).with("call_site_line",site.line as i64).with("call_site_column",site.column as i64).with("call_site_end_line",site.end_line as i64).with("call_site_end_column",site.end_column as i64);if targets.len()>1{p=p.with("call_site_alternatives",targets.len() as i64).with("alternative_kind","cfg_alternative")}g.add_edge(caller,ids[*target],EdgeType::Calls,p).map_err(|e|ParserError::GraphError(e.to_string()))?;}}
    Err(reason)=>{
        let mut row = serde_json::json!({"callee":site.name,"callerName":site.owner.map(|i|ir.functions[i].name.as_str()).unwrap_or("<file>"),"line":site.line,"column":site.column,"endLine":site.end_line,"endColumn":site.end_column,"callSiteId":id,"isDirect":site.binding.is_some(),"reason":reason});
        // a call kept open only by preprocessor branches carries them for the server
        if matches!(reason, "conditional_context" | "uncertain_function_context") && self.external_ignoring_branches(ir, site) {
            row["condition"] = branches_json(&site.branches);
            row["conditionalReason"] = "external_or_macro_unproven".into();
        }
        unresolved.entry(caller).or_default().push(row)
    }
   }
        }
        for (i, id) in ids
            .iter()
            .copied()
            .enumerate()
            .map(|(i, id)| (Some(i), id))
            .chain(std::iter::once((None, file)))
        {
            let rows = unresolved.remove(&id).unwrap_or_default();
            let mut p = g
                .get_node(id)
                .map_err(|e| ParserError::GraphError(e.to_string()))?
                .properties
                .clone()
                .with("language", "c")
                .with("unresolved_count", rows.len() as i64)
                .with(
                    "unresolved_calls",
                    rows.iter()
                        .filter_map(|r| r["callee"].as_str().map(str::to_owned))
                        .collect::<Vec<_>>(),
                )
                .with(
                    "unresolved_call_sites",
                    serde_json::to_string(&rows)
                        .map_err(|e| ParserError::GraphError(e.to_string()))?,
                );
            if let Some(i) = i {
                p = p
                    .with("declaration_start_byte", self.functions[i].start as i64)
                    .with("declaration_end_byte", self.functions[i].end as i64);
                // a definition in preprocessor branches exists only under their conditions
                if !self.functions[i].branches.is_empty() {
                    p = p.with("c_branches", branches_json(&self.functions[i].branches).to_string());
                }
            } else {
                let prototypes: serde_json::Map<String, serde_json::Value> = self
                    .prototype_branches
                    .iter()
                    .map(|(name, all)| (name.clone(), serde_json::json!(all.iter().map(|b| branches_json(b)).collect::<Vec<_>>())))
                    .collect();
                p = p.with("c_prototype_branches", serde_json::Value::Object(prototypes).to_string());
                // the file's `#include "…"` and their branches
                let includes: Vec<serde_json::Value> = self
                    .includes
                    .iter()
                    .map(|(name, branches)| serde_json::json!({"name": name, "condition": branches_json(branches)}))
                    .collect();
                p = p
                    .with("source_ast_has_error", self.partial)
                    .with("c_includes", serde_json::to_string(&includes).unwrap_or_else(|_| "[]".into()));
            }
            g.update_node_properties(id, p)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
        Ok(())
    }
}

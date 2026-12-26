// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Recognises Catch2 and doctest test-case macros (including typed
//   and templated variants) so their titles become test functions; adds evidence-collecting extraction and tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for C++ source code

use codegraph_parser_api::{CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::visitor::CppVisitor;


/// the macros of Catch2 and doctest whose first text argument is the title of a test.
/// (and those written once for several types)
const CASE_MACROS: [&str; 8] = ["TEST_CASE_METHOD", "TEST_CASE_FIXTURE", "SCENARIO_METHOD", "TEST_CASE", "SCENARIO", "TEMPLATE_TEST_CASE_METHOD", "TEMPLATE_TEST_CASE", "TEST_CASE_TEMPLATE"];

/// The arguments of a test macro, from after its `(` to the `)` that closes it, when the body follows.
fn case_arguments(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let (mut depth, mut quoted, mut i) = (0usize, false, 0usize);
    while i < bytes.len().min(2000) {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'\n' if quoted => return None,
            _ if quoted => {}
            b'(' => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b')' => return text[i + 1..].trim_start().starts_with('{').then(|| &text[..i]),
            b'{' | b';' | b'#' => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

// Catch2 literal TEST_CASEs have a function body but no C++ declarator.
// Substitute only a code token at the start of a line, preserving every offset.
fn catch_cases(source: &str, tree: &tree_sitter::Tree) -> Option<(String, std::collections::HashMap<usize, String>)> {
    let mut cases = std::collections::HashMap::new();
    let mut text = source.to_owned();
    let mut offset = 0;
    for (row, line) in source.split_inclusive('\n').enumerate() {
        let start = offset + line.len() - line.trim_start().len();
        offset += line.len();
        let declaration = line.trim_start();
        // also the forms with a fixture (a member function of it) and the other names
        let Some((macro_name, args)) = CASE_MACROS.iter().find_map(|m| Some((*m, declaration.strip_prefix(m)?.strip_prefix('(')?))) else { continue };
        // (the body may be on the same line, its brace on the next one, the arguments on several)
        let Some(head) = case_arguments(&source[offset - args.len()..]) else { continue };
        let args = head;
        let (fixture, title) = match args.trim_start() {
            title if title.starts_with('"') => ("", title),
            other => match other.split_once(',') {
                Some((fixture, title)) if macro_name.ends_with("_METHOD") || macro_name.ends_with("_FIXTURE") => (fixture.trim(), title.trim_start()),
                _ => continue,
            },
        };
        if !title.starts_with('"') || !fixture.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | ':')) { continue; }
        let Some(token) = tree.root_node().descendant_for_byte_range(start, start + macro_name.len()) else { continue };
        if token.start_byte() != start || !matches!(token.kind(), "identifier" | "macro_identifier" | "type_identifier") { continue; }
        let width = macro_name.len() + 1 + head.len() + 1;
        let name = format!("void {fixture}{}{}{}()", if fixture.is_empty() { "" } else { "::" }, if macro_name.contains("TEMPLATE") { crate::evidence::TYPED_CASE } else { "t" }, row + 1);
        let written = &source[start..start + width];
        if name.len() > written.find('\n').unwrap_or(width) { continue; }
        let mut blank: Vec<u8> = written.bytes().map(|b| if matches!(b, b'\n' | b'\r') { b } else { b' ' }).collect();
        blank[..name.len()].copy_from_slice(name.as_bytes());
        let Ok(blank) = String::from_utf8(blank) else { continue };
        text.replace_range(start..start + width, &blank);
        cases.insert(row + 1, if written.contains('\n') { written.split_whitespace().collect::<Vec<_>>().join(" ") } else { written.to_owned() });
    }
    (!cases.is_empty()).then_some((text, cases))
}

pub(crate) fn extract_with_evidence(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<(CodeIR, crate::evidence::Evidence), ParserError> {
    let mut parser = Parser::new();
    let language = tree_sitter_cpp::LANGUAGE.into();
    parser
        .set_language(&language)
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    // identifiers alone on their line, from the original text
    let macro_sites = crate::macro_scope::macro_sites(source);
    let macro_uses = crate::macro_expansion::macro_uses(source);
    let class_text: String;
    let unmarked = crate::macro_scope::blank_leading_macros(source);
    let source: &str = unmarked.as_deref().unwrap_or(source);
    let filled = codegraph_parser_api::cfamily_recovery::blank_macro_groups(source);
    let source: &str = filled.as_deref().unwrap_or(source);
    // thread-safety and export annotations blanked, offsets unchanged
    let annotated = crate::annotations::blank_annotations(source);
    let source: &str = annotated.as_deref().unwrap_or(source);
    // `XXH3_128::reset()` is a member of a class, not a macro before `::reset()`
    let (scopes, scoped) = crate::annotations::upper_case_scopes(source);
    let source: &str = scoped.as_deref().unwrap_or(source);
    let original = parser.parse(source, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;
    let cases = CASE_MACROS.iter().any(|m| source.contains(m)).then(|| catch_cases(source, &original)).flatten();
    let (source, original) = if let Some((normalized, _)) = &cases {
        let tree = parser.parse(normalized, None).ok_or_else(||
            ParserError::ParseError(file_path.to_path_buf(), "Failed to parse test body".into()))?;
        (normalized.as_str(), tree)
    } else { (source, original) };
    // attributes in positions the grammar rejects are blanked (offsets and lines unchanged) when that removes
    // parse errors; the original text still gives the macro facts below
    let attribute_free = codegraph_parser_api::cfamily_attributes::reparse_without_attributes(source, &original, &mut parser);
    let (parsed, original): (&str, _) = match &attribute_free {
        Some((text, tree)) => (text.as_str(), tree.clone()),
        None => (source, original),
    };
    let recovered = codegraph_parser_api::cfamily_recovery::reparse(parsed, &original, &mut parser, true);
    let (parsed, original): (&str, _) = match &recovered {
        Some((text, tree)) => (text.as_str(), tree.clone()),
        None => (parsed, original),
    };
    // a class the grammar loses because of the macros used in its body
    let without_uses = crate::macro_scope::blank_uses_of_lost_classes(parsed, &original, &macro_uses);
    let (parsed, original, lost_uses): (&str, _, _) = match without_uses {
        Some((text, forms)) => {
            let tree = parser.parse(&text, None).ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
            class_text = text;
            (class_text.as_str(), tree, forms)
        }
        None => (parsed, original, Vec::new()),
    };
    // the file's `#define`s by kind, from the original text
    let macro_definitions = crate::macro_scope::macro_definitions(source);
    // the `#define`s as symbols, from the original text
    let macro_symbols = crate::macro_scope::macro_symbols(source);
    let macro_inline = crate::macro_scope::inline_namespaces_of_macros(source);
    let macro_text = source;
    // namespace-scope invocations of the file's function-like macros blanked, offsets unchanged;
    // an invocation the grammar already reads whole (an error-free `macro_declaration`) stays a source structure
    let blanked = crate::macro_scope::blank_scope_macro_invocations(parsed, |start, _| {
        let mut node = original.root_node().descendant_for_byte_range(start, start);
        while let Some(n) = node {
            if n.start_byte() != start {
                return false;
            }
            if n.kind() == "macro_declaration" {
                return !n.has_error();
            }
            node = n.parent();
        }
        false
    });
    let (text, tree): (&str, _) = match &blanked {
        std::borrow::Cow::Borrowed(text) => (text, original),
        std::borrow::Cow::Owned(text) => {
            let tree = parser.parse(text, None).ok_or_else(|| {
                ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
            })?;
            (text.as_str(), tree)
        }
    };
    // member-level macro forms of class bodies with errors blanked, offsets
    // unchanged; the blanked names go with the edges of the methods of those classes for the server to check
    let member_blanked = crate::macro_scope::blank_class_member_macros(text, &tree);
    let (source, tree, class_macros): (&str, _, _) = match &member_blanked {
        None => (text, tree, Vec::new()),
        Some((blanked_text, forms)) => {
            let tree = parser.parse(blanked_text, None).ok_or_else(|| {
                ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
            })?;
            (blanked_text.as_str(), tree, forms.clone())
        }
    };

    let written = (!scopes.is_empty()).then(|| crate::annotations::as_written(source, &scopes));
    let source: &str = written.as_deref().unwrap_or(source);

    // Note: NOT checking root_node.has_error() — C++ files with complex macros,
    // platform-specific extensions, or missing includes often produce partial
    // error nodes while still containing extractable entities.
    let root_node = tree.root_node();
    // the sites the parse puts in the head of a declaration starting on an earlier line
    let mut macro_sites = macro_sites;
    crate::macro_scope::mark_site_heads(&mut macro_sites, &tree, source.as_bytes());

    let mut ir = CodeIR::new(file_path.to_path_buf());

    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    ir.module = Some(ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "cpp".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    });

    // (B): where the parse has errors, the namespaces qualifying namespace-scope declarations
    // come from the lexical brace scan (error recovery may lose or cut a `namespace_definition`)
    let lexical = root_node.has_error().then(|| crate::macro_scope::LexicalNamespaces::scan(source));
    let mut visitor = CppVisitor::new(source.as_bytes());
    visitor.evidence.syntax_partial = root_node.has_error();
    visitor.lexical = lexical.as_ref();
    visitor.evidence.class_macros = class_macros;
    visitor.evidence.class_macros.extend(lost_uses);
    visitor.evidence.macro_definitions = macro_definitions;
    visitor.evidence.macro_symbols = macro_symbols;
    visitor.evidence.macro_alternatives = crate::macro_scope::macros_beside_functions(source);
    visitor.evidence.macro_sites = macro_sites;
    visitor.evidence.macro_uses = macro_uses;
    visitor
        .evidence
        .scan(root_node, source.as_bytes(), "", false);
    // the namespaces that qualify the names are namespaces the lookup knows
    if let Some(lexical) = lexical.as_ref() {
        for namespace in lexical.namespaces() {
            let mut prefix = String::new();
            for part in namespace.split("::") {
                if !prefix.is_empty() {
                    prefix.push_str("::");
                }
                prefix.push_str(part);
                visitor.evidence.namespaces.insert(prefix.clone());
            }
        }
    }
    visitor.visit_node(root_node);
    // an `#include` written inside a namespace (`namespace n {\n#include "h.hpp"\n}`)
    // declares the header's names in that namespace; the lexical scan is the namespace whatever the parse
    if !visitor.evidence.include_starts.is_empty() {
        let scan = crate::macro_scope::LexicalNamespaces::scan(source);
        visitor.evidence.include_namespaces =
            visitor.evidence.include_starts.iter().map(|start| scan.at(*start).to_owned()).collect();
    }
    visitor.evidence.symbol_declarations =
        crate::declarations::collect(root_node, source.as_bytes(), lexical.as_ref());

    if let Some((_, titles)) = &cases {
        let lines: Vec<_> = source.lines().collect();
        for f in &mut visitor.functions {
            let Some(title) = titles.get(&(f.line_start as usize)) else { continue };
            if !f.name.rsplit("::").next().is_some_and(|n| n == format!("t{}", f.line_start) || n == format!("{}{}", crate::evidence::TYPED_CASE, f.line_start)) { continue; }
            let name = format!("{}@{}", title, f.line_start);
            for call in &mut visitor.calls {
                if call.caller == f.name && (f.line_start..=f.line_end).contains(&call.call_site_line) { call.caller = name.clone(); }
            }
            // (`TEST_CASE_METHOD(Fixture, …)`: a member function of the fixture)
            if let Some((fixture, _)) = f.name.rsplit_once("::").filter(|_| title.contains("_METHOD(") || title.contains("_FIXTURE(")) {
                f.parent_class = Some(fixture.to_owned());
            }
            f.name = name;
            f.signature = title.clone();
            f.is_test = true;
            if let Some(body) = lines.get(f.line_start as usize - 1..f.line_end as usize) {
                let mut words = std::collections::BTreeSet::new();
                for word in body.iter().flat_map(|l| l.split(|c: char| !c.is_alphanumeric() && c != '_')) {
                    if word.len() > 1 && word.len() <= 80 { words.insert(word); }
                    if words.len() >= 512 { break; }
                }
                f.attributes.push(format!("test_terms:{}", words.into_iter().collect::<Vec<_>>().join(" ")));
            }
        }
    }
    // what a blanked template parameter asks of the others
    for form in visitor.evidence.class_macros.iter().filter(|m| m.kind == crate::macro_scope::MacroKind::Parameter) {
        let mut depth = 0i32;
        let written: String = macro_text[form.start..].chars().take(400).take_while(|c| {
            depth += i32::from(*c == '(') - i32::from(*c == ')');
            depth > 0 || *c != ')'
        }).collect();
        let names: Vec<String> = written.match_indices("::").map(|(at, _)| written[..at].trim_end())
            .map(|before| before.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("").to_owned())
            .filter(|w| !w.is_empty()).collect();
        if let Some(owner) = visitor.evidence.functions.iter_mut().filter(|f| f.start_byte > form.start).min_by_key(|f| f.start_byte) {
            owner.member_constraints.extend(names);
        }
    }
    // the header written before the group is the one of the first declaration of each branch
    visitor.evidence.inline_namespaces.extend(macro_inline);
    visitor.evidence.typed_suites = crate::evidence::typed_suites(source);
    for shared in codegraph_parser_api::cfamily_recovery::shared_templates(macro_text) {
        let header = &macro_text[shared.header.0..shared.header.1];
        for start in shared.others {
            let Some(ast) = visitor.evidence.functions.iter_mut().find(|f| f.start_byte == start && f.template_signature.is_none()) else { continue };
            let text = format!("{header}\n{}", &source[ast.start_byte..ast.end_byte]);
            let Some(tree) = parser.parse(&text, None) else { continue };
            let mut inner = CppVisitor::new(text.as_bytes());
            inner.visit_node(tree.root_node());
            let Some(read) = inner.evidence.functions.into_iter().next().filter(|f| f.template_signature.is_some()) else { continue };
            if ast.definition_reason.is_none() {
                (ast.definition_reason, ast.template_target) = (read.definition_reason, read.template_target);
            }
            (ast.template_signature, ast.template_types, ast.parameter_signature) = (read.template_signature, read.template_types, read.parameter_signature);
            (ast.returns_call_of, ast.return_exprs, ast.parameter_calls) = (read.returns_call_of, read.return_exprs, read.parameter_calls);
        }
    }
    ir.functions = visitor.functions;
    ir.classes = visitor.classes;
    ir.traits = visitor.traits;
    ir.imports = visitor.imports;
    ir.calls = visitor.calls;
    ir.inheritance = visitor.inheritance;
    ir.implementations = visitor.implementations;

    Ok((ir, visitor.evidence))
}

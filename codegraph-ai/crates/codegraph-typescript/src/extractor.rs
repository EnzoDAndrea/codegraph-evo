// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds an extraction entry point that also returns call evidence,
//   handles HTML script and event-handler content with original positions, uses the bundled grammar, and extends unit
//   tests.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for TypeScript/JavaScript source code

use codegraph_parser_api::{CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::{Node, Parser};

use crate::grammar as tree_sitter_typescript;
use crate::visitor::TypeScriptVisitor;

/// Walk the tree to find the first ERROR or MISSING node and return its
/// row, column, and a short source snippet (≤40 chars). Used by the
/// extractor to log an accurate warning instead of the old hardcoded
/// `(0, 0)` rejection.
fn first_error_position(root: Node<'_>, source: &str) -> Option<(usize, usize, String)> {
    let mut cursor = root.walk();
    let mut stack: Vec<Node<'_>> = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            let start = node.start_position();
            let snippet = source
                .get(node.byte_range())
                .unwrap_or("")
                .chars()
                .take(40)
                .collect::<String>()
                .replace('\n', "\\n");
            return Some((start.row, start.column, snippet));
        }
        let children: Vec<_> = node.children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            // Only descend into subtrees that contain an error — cheaper
            // than walking the entire tree for clean files.
            if child.has_error() || child.is_error() || child.is_missing() {
                stack.push(child);
            }
        }
    }
    None
}

/// Extract code entities and relationships from TypeScript/JavaScript source code
pub fn extract_with_evidence(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<(CodeIR, crate::evidence::Evidence), ParserError> {
    // a raw NUL is an ordinary character of a comment, string or regex for TypeScript, but the end of
    // the input for tree-sitter's lexer: it becomes a space (one byte for one: offsets, rows and columns unchanged)
    let without_nul;
    let source = if source.contains('\0') {
        without_nul = source.replace('\0', " ");
        without_nul.as_str()
    } else {
        source
    };
    // Create tree-sitter parser with appropriate language variant
    let mut parser = Parser::new();

    // Detect if file is JSX/TSX based on extension
    let is_jsx = file_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e, "tsx" | "jsx" | "js" | "mjs" | "cjs"))
        .unwrap_or(false);

    let language = if is_jsx {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    } else {
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
    };

    parser
        .set_language(&language)
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    let mut embedded = crate::embedded::scripts(source, file_path)?;
    if let Some(scripts) = &embedded {
        parser
            .set_included_ranges(&scripts.ranges)
            .map_err(|error| ParserError::ParseError(file_path.to_owned(), error.to_string()))?;
    }
    // Included ranges preserve the original UTF8 bytes, rows and columns.
    // An empty selection means an empty program, never the HTML document.
    let parse_source = if embedded.as_ref().is_some_and(|s| s.ranges.is_empty()) {
        ""
    } else {
        source
    };
    let tree = parser.parse(parse_source, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;

    // tree-sitter is error-tolerant by design — ERROR/MISSING nodes are
    // inserted at points of confusion but the rest of the tree stays
    // intact. Previously we rejected the entire file on any error node,
    // reporting `(0, 0)` regardless of where the actual problem was —
    // GitHub issue #1: TypeScript files with newer-syntax constructs
    // (or grammar gaps in tree-sitter-typescript) lost ALL symbol
    // extraction. Now: log the first error position as a warning and
    // continue extracting. The visitor's catch-all branch already
    // descends into ERROR subtrees and skips unknown nodes safely.
    let root_node = tree.root_node();
    if root_node.has_error() {
        // Eprintln rather than tracing — the parser crates are
        // dependency-light leaves; the LSP/MCP layer captures stderr
        // and routes it through tracing already.
        if let Some((row, col, snippet)) = first_error_position(root_node, source) {
            eprintln!(
                "WARN codegraph_typescript: parse {:?}: tree-sitter error at {}:{} (near `{}`) — extracting symbols from the rest of the file",
                file_path, row, col, snippet,
            );
        } else {
            eprintln!(
                "WARN codegraph_typescript: parse {:?}: tree-sitter reported an error somewhere but couldn't locate it — extracting symbols best-effort",
                file_path,
            );
        }
    }

    // Create IR for this file
    let mut ir = CodeIR::new(file_path.to_path_buf());

    // Create module entity for the file
    let module_name = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let module = ModuleEntity {
        name: module_name.clone(),
        path: file_path.display().to_string(),
        language: "typescript".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };

    ir.module = Some(module);

    // Create visitor and walk the AST
    let mut visitor = TypeScriptVisitor::new(source.as_bytes());
    // embedded scripts and .mjs/.mts files are never CommonJS.
    let commonjs_allowed = embedded.is_none()
        && !file_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e, "mjs" | "mts"));
    visitor.evidence.module = crate::module_bindings::ModuleBindings::extract(
        root_node,
        source.as_bytes(),
        commonjs_allowed,
    );
    visitor.visit_node(root_node);
    visitor.record_object_signatures(root_node);
    crate::evidence::this_members(root_node, source.as_bytes(), &mut visitor.evidence.this_members);
    crate::evidence::this_member_counts(root_node, source.as_bytes(), &mut visitor.evidence.this_member_counts);
    crate::evidence::prototype_facts(root_node, source.as_bytes(), &mut visitor.evidence.prototypes);
    crate::evidence::heritage_facts(root_node, source.as_bytes(), &mut visitor.evidence.prototypes);
    crate::evidence::instance_bindings(
        root_node,
        source.as_bytes(),
        &mut visitor.evidence.instances,
        &mut visitor.evidence.local_names,
    );
    if embedded.is_none() {
        embedded = crate::embedded::angular_inline(
            source,
            file_path,
            root_node,
            &visitor.evidence.module,
        )?;
    }
    if let Some(scripts) = &embedded {
        let visible: Vec<_> = visitor.evidence.functions.iter().filter(|function| {
            function.binding_name.is_some() && function.binding_scope.as_ref().is_some_and(|scope| scope.start == root_node.start_byte() && scope.end == root_node.end_byte())
                && scripts.metadata["scriptRoles"].as_array().into_iter().flatten().any(|role| {
                    role["templateVisible"] == true && role["startByte"].as_u64().is_some_and(|start| start as usize <= function.range.start)
                        && role["endByte"].as_u64().is_some_and(|end| function.range.end <= end as usize)
                })
        }).map(|function| serde_json::json!({"name":function.binding_name,"startByte":function.range.start,"endByte":function.range.end})).collect();
        let roles: Vec<_> = scripts.metadata["scriptRoles"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for function in &mut visitor.evidence.functions {
            if !function.binding_scope.as_ref().is_some_and(|scope| {
                scope.start == root_node.start_byte() && scope.end == root_node.end_byte()
            }) {
                continue;
            }
            let role = roles.iter().find(|role| {
                role["startByte"]
                    .as_u64()
                    .is_some_and(|start| start as usize <= function.range.start)
                    && role["endByte"]
                        .as_u64()
                        .is_some_and(|end| function.range.end <= end as usize)
            });
            if let Some(role) = role.filter(|role| {
                role["isolated"] == true
                    || role["setup"] == true
                    || scripts.metadata["format"] == "svelte" && role["module"] == false
            }) {
                if let Some(range) = scripts
                    .ranges
                    .iter()
                    .find(|r| Some(r.start_byte as u64) == role["startByte"].as_u64())
                {
                    function.binding_scope = Some(crate::evidence::SourceRange {
                        start: range.start_byte,
                        end: range.end_byte,
                        line: range.start_point.row + 1,
                        end_line: range.end_point.row + 1,
                        column: range.start_point.column + 1,
                        end_column: range.end_point.column + 1,
                    });
                }
            }
        }
        for (call, site) in visitor.calls.iter_mut().zip(&visitor.evidence.calls) {
            let role = roles.iter().find(|role| {
                role["startByte"]
                    .as_u64()
                    .is_some_and(|start| start as usize <= site.range.start)
                    && role["endByte"]
                        .as_u64()
                        .is_some_and(|end| site.range.end <= end as usize)
            });
            let cross_segment_import = match scripts.metadata["format"].as_str() {
                Some("svelte") => {
                    role.is_some_and(|r| r["module"] == true)
                        && roles.iter().any(|r| r["module"] == false)
                }
                Some("vue") => {
                    role.is_some_and(|r| r["setup"] == false)
                        && roles.iter().any(|r| r["setup"] == true)
                }
                Some("html" | "htm") => roles.len() > 1,
                _ => false,
            };
            if cross_segment_import
                && visitor
                    .evidence
                    .module
                    .imported_receiver(call.callee.split('.').next().unwrap_or(""))
            {
                call.is_direct = false;
            }
        }
        let imports_visible = scripts.metadata["scriptRoles"]
            .as_array()
            .is_some_and(|roles| {
                !roles.is_empty() && roles.iter().all(|r| r["templateVisible"] == true)
            });
        let mut metadata = scripts.metadata.clone();
        metadata["templateBindings"] = serde_json::json!(visible);
        visitor.evidence.embedded = Some(metadata);
        parser
            .set_language(&crate::grammar::LANGUAGE_TYPESCRIPT_EXPRESSION.into())
            .map_err(|error| ParserError::ParseError(file_path.to_owned(), error.to_string()))?;
        for expression in &scripts.expressions {
            parser
                .set_included_ranges(&[*expression])
                .map_err(|error| {
                    ParserError::ParseError(file_path.to_owned(), error.to_string())
                })?;
            let tree = parser.parse(source, None).ok_or_else(|| {
                ParserError::ParseError(
                    file_path.to_owned(),
                    "Template expression parse failed".into(),
                )
            })?;
            let first_call = visitor.calls.len();
            let first_function = visitor.evidence.functions.len();
            visitor.visit_node(tree.root_node());
            for (call, site) in visitor.calls[first_call..]
                .iter_mut()
                .zip(&visitor.evidence.calls[first_call..])
            {
                let root = call.callee.split('.').next().unwrap_or("");
                let shadowed = scripts.metadata["scopes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|scope| {
                        scope["startByte"]
                            .as_u64()
                            .is_some_and(|start| start as usize <= site.range.start)
                            && scope["endByte"]
                                .as_u64()
                                .is_some_and(|end| site.range.end <= end as usize)
                            && scope["names"].as_array().is_some_and(|names| {
                                names.iter().any(|name| name.as_str() == Some(root))
                            })
                    });
                let local = visitor.evidence.functions[first_function..]
                    .iter()
                    .any(|function| {
                        function.binding_name.as_deref() == Some(root)
                            && function
                                .binding_scope
                                .as_ref()
                                .is_some_and(|scope| scope.contains(site.range.start))
                            || function.self_name.as_deref() == Some(root)
                                && function.range.contains(site.range.start)
                    });
                let proven = visible
                    .iter()
                    .any(|binding| binding["name"].as_str() == Some(root))
                    || local
                    || imports_visible && visitor.evidence.module.imported_receiver(root);
                call.is_direct &= !shadowed && proven;
            }
        }
        for call in &scripts.angular_calls {
            visitor.calls.push(
                codegraph_parser_api::CallRelation::new(
                    "<module>",
                    &call.raw_callee,
                    call.range.line,
                )
                .indirect(),
            );
            visitor.evidence.calls.push(call.clone());
        }
        for handler in &scripts.handlers {
            let errors = append_html_handler(&mut visitor, source, file_path, *handler)?;
            if errors { visitor.evidence.embedded.as_mut().unwrap()["handlerHasError"] = true.into(); }
        }
    }

    // Transfer extracted entities to IR
    ir.functions = visitor.functions;
    ir.classes = visitor.classes;
    ir.traits = visitor.interfaces;
    ir.imports = visitor.imports;
    if let Some(scripts) = embedded {
        ir.imports.extend(
            scripts
                .external
                .into_iter()
                .map(|src| codegraph_parser_api::ImportRelation::new("current_module", src)),
        );
    }
    ir.calls = visitor.calls;
    ir.implementations = visitor.implementations;
    ir.inheritance = visitor.inheritance;
    ir.type_references = visitor.type_references;

    Ok((ir, visitor.evidence))
}

fn append_html_handler(visitor: &mut TypeScriptVisitor<'_>, original: &str, path: &Path, range: tree_sitter::Range) -> Result<bool, ParserError> {
    use crate::decoded_source::DecodedSource;
    use codegraph_parser_api::truncate_body_prefix;
    let decoded = DecodedSource::html_attribute(original, range.start_byte, range.end_byte);
    let mut parser = Parser::new();
    parser.set_language(&crate::grammar::LANGUAGE_TSX.into()).map_err(|e| ParserError::ParseError(path.to_owned(),e.to_string()))?;
    let tree = parser.parse(&decoded.text,None).ok_or_else(|| ParserError::ParseError(path.to_owned(),"HTML handler parse failed".into()))?;
    let mut fragment = TypeScriptVisitor::new(decoded.text.as_bytes());
    fragment.visit_node(tree.root_node());
    let base = visitor.functions.len();
    // Anonymous names embed their start position; rename decoded to original.
    let positions: Vec<(String, String)> = fragment.evidence.functions.iter().map(|evidence| {
        let original_start = decoded.range(original, &evidence.range);
        (format!("callback@{}:{}", evidence.range.line, evidence.range.column - 1),
            format!("callback@{}:{}", original_start.line, original_start.column - 1))
    }).collect();
    for function in &mut fragment.functions {
        function.name = function.name.split("::").map(|segment| {
            positions.iter().find(|(decoded, _)| decoded == segment).map_or(segment, |(_, renamed)| renamed.as_str())
        }).collect::<Vec<_>>().join("::");
    }
    for (function,evidence) in fragment.functions.iter_mut().zip(&mut fragment.evidence.functions) {
        evidence.range = decoded.range(original,&evidence.range);
        evidence.body = evidence.body.as_ref().map(|body| decoded.range(original,body));
        evidence.binding_scope = evidence.binding_scope.as_ref().map(|scope| decoded.range(original,scope));
        evidence.owner = evidence.owner.map(|owner| base + owner);
        if evidence.class_start.is_none() { function.name = format!("handler@{}::{}",range.start_byte,function.name); }
        evidence.class_start = evidence.class_start.map(|start| decoded.start(start));
        evidence.this_context = evidence.this_context.map(|(start,static_)| (decoded.start(start),static_));
        function.line_start = evidence.range.line;
        function.line_end = evidence.range.end_line;
        if let Some(body) = &evidence.body {
            function.signature = original[evidence.range.start..body.start].trim().to_owned();
            function.body_prefix = Some(truncate_body_prefix(&original[body.start..body.end]).to_owned());
        }
    }
    for (class,evidence) in fragment.classes.iter_mut().zip(&mut fragment.evidence.classes) {
        evidence.range = decoded.range(original,&evidence.range);
        evidence.binding_scope = decoded.range(original,&evidence.binding_scope);
        evidence.body = evidence.body.as_ref().map(|body| decoded.range(original,body));
        class.line_start = evidence.range.line;
        class.line_end = evidence.range.end_line;
        class.body_prefix = evidence.body.as_ref().map(|body| truncate_body_prefix(&original[body.start..body.end]).to_owned());
    }
    for (call,site) in fragment.calls.iter_mut().zip(&mut fragment.evidence.calls) {
        let owner = site.owner;
        site.range = decoded.range(original,&site.range);
        site.callee = decoded.range(original,&site.callee);
        site.raw_callee = original[site.callee.start..site.callee.end].to_owned();
        call.call_site_line = site.range.line;
        call.caller = owner.map(|owner| fragment.functions[owner].name.clone()).unwrap_or_else(|| "<module>".to_owned());
        site.owner = owner.map(|owner| base+owner);
        // HTML's document/form/element environment can hide a global name.
        // Prove local handler bindings and local class receivers only.
        let local = fragment.evidence.functions.iter().any(|function|
            function.binding_name.as_deref() == Some(call.callee.as_str()) && function.binding_scope.as_ref().is_some_and(|scope|scope.contains(site.range.start))
                || function.self_name.as_deref() == Some(call.callee.as_str()) && function.range.contains(site.range.start));
        let constructor = site.kind == "new" && fragment.evidence.classes.iter().any(|class|
            class.binding_name.as_deref() == Some(call.callee.as_str()) && class.binding_scope.contains(site.range.start)
                || class.self_name.as_deref() == Some(call.callee.as_str()) && class.range.contains(site.range.start));
        let this = site.raw_callee.starts_with("this.") && owner.is_some_and(|i|fragment.evidence.functions[i].this_context.is_some());
        call.is_direct &= local || constructor || this;
    }
    visitor.functions.extend(fragment.functions);
    visitor.classes.extend(fragment.classes);
    visitor.calls.extend(fragment.calls);
    visitor.evidence.functions.extend(fragment.evidence.functions);
    visitor.evidence.classes.extend(fragment.evidence.classes);
    visitor.evidence.calls.extend(fragment.evidence.calls);
    Ok(tree.root_node().has_error())
}

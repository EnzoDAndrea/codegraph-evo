// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! parse embedded scripts at their original byte positions.
use codegraph_parser_api::ParserError;
use std::path::Path;
use tree_sitter::{Node, Parser, Range};

pub(crate) struct Scripts {
    pub ranges: Vec<Range>,
    pub external: Vec<String>,
    pub expressions: Vec<Range>,
    pub metadata: serde_json::Value,
    pub angular_calls: Vec<crate::evidence::CallEvidence>,
    pub handlers: Vec<Range>,
}

fn text<'a>(node: Node, source: &'a str) -> &'a str {
    &source[node.byte_range()]
}

fn attribute(node: Node, source: &str) -> Option<(String, String)> {
    let mut cursor = node.walk();
    let name = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "attribute_name")?;
    let mut cursor = node.walk();
    let value = node
        .named_children(&mut cursor)
        .find(|child| matches!(child.kind(), "attribute_value" | "quoted_attribute_value"))
        .map(|child| text(child, source).trim_matches(['\'', '"']).to_owned())
        .unwrap_or_default();
    Some((text(name, source).to_ascii_lowercase(), value))
}

pub(crate) fn scripts(source: &str, path: &Path) -> Result<Option<Scripts>, ParserError> {
    if !matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("html" | "htm" | "vue" | "svelte")
    ) {
        return Ok(None);
    }
    let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let mut parser = Parser::new();
    let language = match extension {
        "vue" => crate::grammar::LANGUAGE_VUE,
        "svelte" => crate::grammar::LANGUAGE_SVELTE,
        _ => crate::grammar::LANGUAGE_HTML,
    };
    parser
        .set_language(&language.into())
        .map_err(|error| ParserError::ParseError(path.to_owned(), error.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(path.to_owned(), "HTML parse failed".into()))?;
    let mut result = Scripts {
        ranges: Vec::new(),
        external: Vec::new(),
        expressions: Vec::new(),
        metadata: serde_json::json!({"format": extension, "components": [], "scopes": [], "scriptRoles": [], "formatHasError": tree.root_node().has_error()}),
        angular_calls: Vec::new(),
        handlers: Vec::new(),
    };
    let mut pending = vec![tree.root_node()];
    while let Some(node) = pending.pop() {
        if node.kind() == "script_element" {
            let mut cursor = node.walk();
            let children: Vec<_> = node.named_children(&mut cursor).collect();
            let Some(start) = children.iter().find(|child| child.kind() == "start_tag") else {
                continue;
            };
            let mut cursor = start.walk();
            let attributes: Vec<_> = start
                .named_children(&mut cursor)
                .filter(|child| child.kind() == "attribute")
                .filter_map(|child| attribute(child, source))
                .collect();
            if let Some((_, src)) = attributes.iter().find(|(name, _)| name == "src") {
                if !src.is_empty() {
                    result.external.push(src.clone());
                }
                continue;
            }
            let executable = attributes
                .iter()
                .find(|(name, _)| name == "type")
                .map(|(_, kind)| {
                    matches!(
                        kind.trim().to_ascii_lowercase().as_str(),
                        "" | "module"
                            | "text/javascript"
                            | "application/javascript"
                            | "text/ecmascript"
                            | "application/ecmascript"
                    )
                })
                .unwrap_or(true);
            let supported = attributes
                .iter()
                .find(|(name, _)| name == "lang")
                .map(|(_, lang)| matches!(lang.as_str(), "js" | "javascript" | "ts" | "typescript"))
                .unwrap_or(true);
            if executable && supported {
                if let Some(body) = children.iter().find(|child| child.kind() == "raw_text") {
                    if body.end_byte() > body.start_byte() {
                        result.ranges.push(body.range());
                        result.metadata["scriptRoles"].as_array_mut().unwrap().push(serde_json::json!({
                            "startByte":body.start_byte(),"endByte":body.end_byte(),
                            "templateVisible": extension == "svelte" || extension == "vue" && attributes.iter().any(|(key,_)| key == "setup"),
                            "module": attributes.iter().any(|(key,value)| key == "module" || key == "context" && value == "module"),
                            "setup": attributes.iter().any(|(key,_)| key == "setup"),
                            "isolated": attributes.iter().any(|(key,value)| key == "type" && value == "module")
                        }));
                    }
                }
            }
        } else if node.kind() != "style_element" {
            if matches!(extension, "html" | "htm") && node.kind() == "attribute" {
                if let Some((name, _)) = attribute(node, source).filter(|(name,_)| event_attribute(name)) {
                    let mut cursor = node.parent().unwrap().walk();
                    let duplicate = node.parent().unwrap().named_children(&mut cursor).take_while(|n| *n != node)
                        .any(|n| n.kind() == "attribute" && attribute(n,source).is_some_and(|(other,_)| other == name));
                    if !duplicate {
                        let mut cursor = node.walk();
                        let value = node.named_children(&mut cursor).find(|n| matches!(n.kind(), "attribute_value" | "quoted_attribute_value"));
                        if let Some(value) = value {
                            let (start,end) = if value.kind() == "quoted_attribute_value" { (value.start_byte()+1,value.end_byte()-1) } else { (value.start_byte(),value.end_byte()) };
                            if start < end { result.handlers.push(physical_range(source,start,end)); }
                        }
                    }
                }
            }
            let expression = match (extension, node.kind()) {
                ("vue", "interpolation") => {
                    let mut cursor = node.walk();
                    {
                        let found = node
                            .named_children(&mut cursor)
                            .find(|n| n.kind() == "raw_text");
                        found
                    }
                }
                ("vue", "directive_attribute") => {
                    let mut cursor = node.walk();
                    let value = node
                        .named_children(&mut cursor)
                        .find(|n| matches!(n.kind(), "attribute_value" | "quoted_attribute_value"));
                    value.map(|v| {
                        if v.kind() == "quoted_attribute_value" {
                            let mut cursor = v.walk();
                            {
                                let found = v
                                    .named_children(&mut cursor)
                                    .find(|n| n.kind() == "attribute_value")
                                    .unwrap_or(v);
                                found
                            }
                        } else {
                            v
                        }
                    })
                }
                ("vue", "dynamic_directive_inner_value") => Some(node),
                ("svelte", "svelte_raw_text") => {
                    let parent = node.parent().unwrap();
                    if parent.kind() == "each_start"
                        && parent.child_by_field_name("parameter") == Some(node)
                    {
                        None
                    } else if matches!(
                        parent.kind(),
                        "snippet_start" | "catch_start" | "then_start"
                    ) {
                        None
                    } else {
                        Some(node)
                    }
                }
                _ => None,
            };
            if let Some(expression) = expression {
                let original = text(expression, source);
                let mut trimmed = original.trim();
                let mut offset = original.len() - original.trim_start().len();
                if extension == "vue" && node.kind() == "directive_attribute" {
                    let attribute = text(node, source);
                    if attribute.starts_with("v-slot") || attribute.starts_with('#') {
                        if let Some(scope) = node.parent().and_then(|n| n.parent()) {
                            add_scope(&mut result.metadata, scope, trimmed);
                        }
                        continue;
                    }
                    if attribute.starts_with("v-for") {
                        let separator = trimmed
                            .find(" in ")
                            .map(|at| (at, 4))
                            .or_else(|| trimmed.find(" of ").map(|at| (at, 4)));
                        let Some((at, width)) = separator else {
                            continue;
                        };
                        if let Some(scope) = node.parent().and_then(|n| n.parent()) {
                            add_scope(&mut result.metadata, scope, &trimmed[..at]);
                        }
                        offset += at + width;
                        trimmed = &trimmed[at + width..];
                        let leading = trimmed.len() - trimmed.trim_start().len();
                        offset += leading;
                        trimmed = trimmed.trim();
                    }
                }
                if !trimmed.is_empty() {
                    let start = expression.start_byte() + offset;
                    result
                        .expressions
                        .push(physical_range(source, start, start + trimmed.len()));
                }
            }
            if extension == "svelte" {
                if node.kind() == "svelte_raw_text" {
                    let parent = node.parent().unwrap();
                    if parent.kind() == "each_start"
                        && parent.child_by_field_name("parameter") == Some(node)
                        || matches!(
                            parent.kind(),
                            "snippet_start" | "catch_start" | "then_start"
                        )
                    {
                        if let Some(scope) = parent.parent() {
                            add_scope(&mut result.metadata, scope, text(node, source));
                        }
                    }
                }
                if node.kind() == "attribute_name" && text(node, source).starts_with("let:") {
                    if let Some(scope) = node
                        .parent()
                        .and_then(|n| n.parent())
                        .and_then(|n| n.parent())
                    {
                        add_scope(&mut result.metadata, scope, &text(node, source)[4..]);
                    }
                }
            }
            if node.kind() == "tag_name"
                && text(node, source)
                    .chars()
                    .next()
                    .is_some_and(char::is_uppercase)
                && node
                    .parent()
                    .is_some_and(|n| matches!(n.kind(), "start_tag" | "self_closing_tag"))
            {
                result.metadata["components"].as_array_mut().unwrap().push(serde_json::json!({"name":text(node,source), "startByte":node.start_byte(), "endByte":node.end_byte()}));
            }
            let mut cursor = node.walk();
            pending.extend(node.named_children(&mut cursor));
        }
    }
    result.ranges.sort_by_key(|range| range.start_byte);
    result
        .expressions
        .sort_by_key(|range| (range.start_byte, range.end_byte));
    result
        .expressions
        .dedup_by_key(|range| (range.start_byte, range.end_byte));
    result.metadata["scripts"] = serde_json::json!(result
        .ranges
        .iter()
        .map(|r| serde_json::json!({"startByte": r.start_byte,"endByte":r.end_byte}))
        .collect::<Vec<_>>());
    result.metadata["expressions"] = serde_json::json!(result
        .expressions
        .iter()
        .map(|r| serde_json::json!({"startByte": r.start_byte,"endByte":r.end_byte}))
        .collect::<Vec<_>>());
    result.handlers.sort_by_key(|range| range.start_byte);
    result.metadata["handlers"] = serde_json::json!(result.handlers.iter().map(|r|
        serde_json::json!({"startByte":r.start_byte,"endByte":r.end_byte,"executionContext":"html_event_handler"})).collect::<Vec<_>>());
    if matches!(extension, "html" | "htm") {
        let (calls, errors) = angular_calls(source, path, None)?;
        result.metadata["angularCandidateCalls"] = serde_json::json!(calls
            .iter()
            .map(|call| candidate(call, path))
            .collect::<Vec<_>>());
        result.metadata["angularCandidateHasError"] = errors.into();
    }
    Ok(Some(result))
}

fn event_attribute(name: &str) -> bool {
    // frozen WHATWG GlobalEventHandlers/WindowEventHandlers.
    static NAMES: std::sync::OnceLock<std::collections::BTreeSet<String>> = std::sync::OnceLock::new();
    NAMES
        .get_or_init(|| serde_json::from_str(include_str!("../grammar/html/event-attributes.json")).unwrap())
        .contains(name)
}

fn add_scope(metadata: &mut serde_json::Value, scope: Node, bindings: &str) {
    let names: Vec<_> = bindings
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|s| !s.is_empty() && !s.chars().next().unwrap().is_numeric())
        .collect();
    metadata["scopes"].as_array_mut().unwrap().push(serde_json::json!({"startByte":scope.start_byte(),"endByte":scope.end_byte(),"names":names}));
}

fn physical_range(source: &str, start: usize, end: usize) -> Range {
    fn point(source: &str, byte: usize) -> tree_sitter::Point {
        let prefix = &source.as_bytes()[..byte];
        tree_sitter::Point {
            row: prefix.iter().filter(|b| **b == b'\n').count(),
            column: prefix
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(byte, |at| byte - at - 1),
        }
    }
    Range {
        start_byte: start,
        end_byte: end,
        start_point: point(source, start),
        end_point: point(source, end),
    }
}

fn candidate(call: &crate::evidence::CallEvidence, path: &Path) -> serde_json::Value {
    let mut value = serde_json::json!({"callee": call.raw_callee,"line":call.range.line,"callSiteId":call.id(path),"isDirect":false,"reason":"angular_template_binding_unproven"});
    call.unresolved(&mut value);
    value
}

fn angular_calls(
    source: &str,
    path: &Path,
    region: Option<Range>,
) -> Result<(Vec<crate::evidence::CallEvidence>, bool), ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&crate::grammar::LANGUAGE_ANGULAR.into())
        .map_err(|e| ParserError::ParseError(path.to_owned(), e.to_string()))?;
    if let Some(region) = region {
        parser
            .set_included_ranges(&[region])
            .map_err(|e| ParserError::ParseError(path.to_owned(), e.to_string()))?;
    }
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(path.to_owned(), "Angular parse failed".into()))?;
    let mut pending = vec![tree.root_node()];
    let mut calls = Vec::new();
    let scopes = angular_scopes(tree.root_node(), source);
    while let Some(node) = pending.pop() {
        if matches!(node.kind(), "script_element" | "style_element") {
            continue;
        }
        if node.kind() == "call_expression" {
            if let Some(function) = node.child_by_field_name("function") {
                let mut site = node;
                while let Some(parent) = site.parent().filter(|p| {
                    p.kind() == "member_expression" && p.child_by_field_name("call") == Some(site)
                }) {
                    site = parent;
                }
                let range = crate::evidence::SourceRange::from_node(site);
                let mut callee = crate::evidence::SourceRange::from_node(function);
                callee.start = range.start;
                callee.line = range.line;
                callee.column = range.column;
                let raw_callee = source[callee.start..callee.end].to_owned();
                let head = raw_callee.split('.').next().unwrap_or("");
                let blocked = matches!(head, "$event" | "$any")
                    || !raw_callee.starts_with("this.")
                        && scopes.iter().any(|(start, end, name)| {
                            *start <= range.start && range.end <= *end && name == head
                        });
                calls.push(crate::evidence::CallEvidence {
                    template_scope_blocked: blocked,
                    range,
                    raw_callee,
                    callee,
                    owner: None,
                    kind: "call",
                });
            }
        }
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor));
    }
    calls.sort_by_key(|c| (c.range.start, c.range.end));
    Ok((calls, tree.root_node().has_error()))
}

fn angular_scopes(root: Node, source: &str) -> Vec<(usize, usize, String)> {
    fn named(node: Node) -> Vec<Node> {
        let mut cursor = node.walk();
        let result = node.named_children(&mut cursor).collect();
        result
    }
    fn enclosing<'tree>(mut node: Node<'tree>, kinds: &[&str]) -> Option<Node<'tree>> {
        loop {
            if kinds.contains(&node.kind()) {
                return Some(node);
            }
            node = node.parent()?;
        }
    }
    let mut scopes = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if matches!(node.kind(), "script_element" | "style_element") {
            continue;
        }
        if node.kind() == "for_statement" {
            if let (Some(declaration), Some(body)) = (
                node.child_by_field_name("declaration"),
                node.child_by_field_name("body"),
            ) {
                if let Some(name) = declaration.child_by_field_name("name") {
                    scopes.push((
                        body.start_byte(),
                        body.end_byte(),
                        text(name, source).to_owned(),
                    ));
                    if let Some(track) = declaration.child_by_field_name("track") {
                        scopes.push((
                            track.start_byte(),
                            track.end_byte(),
                            text(name, source).to_owned(),
                        ));
                    }
                }
                if let Some(reference) = node.child_by_field_name("reference") {
                    for alias in named(reference)
                        .into_iter()
                        .filter(|n| n.kind() == "assignment_expression")
                    {
                        if let Some(name) = alias.child_by_field_name("name") {
                            scopes.push((
                                body.start_byte(),
                                body.end_byte(),
                                text(name, source).to_owned(),
                            ));
                        }
                    }
                }
            }
        }
        if matches!(node.kind(), "if_statement" | "else_if_statement") {
            if let (Some(reference), Some(body)) = (
                node.child_by_field_name("reference"),
                node.child_by_field_name("consequence"),
            ) {
                for name in named(reference)
                    .into_iter()
                    .filter(|n| n.kind() == "identifier")
                {
                    scopes.push((
                        body.start_byte(),
                        body.end_byte(),
                        text(name, source).to_owned(),
                    ));
                }
            }
        }
        if node.kind() == "let_statement" {
            if let Some(scope) = enclosing(
                node.parent().unwrap_or(root),
                &["statement_block", "document"],
            ) {
                for assignment in named(node)
                    .into_iter()
                    .filter(|n| n.kind() == "assignment_expression")
                {
                    if let Some(name) = assignment.child_by_field_name("name") {
                        scopes.push((
                            node.end_byte(),
                            scope.end_byte(),
                            text(name, source).to_owned(),
                        ));
                    }
                }
            }
        }
        if node.kind() == "structural_assignment" {
            if let (Some(name), Some(element)) = (
                node.child_by_field_name("name"),
                enclosing(node, &["element"]),
            ) {
                scopes.push((
                    element.start_byte(),
                    element.end_byte(),
                    text(name, source).to_owned(),
                ));
            }
        }
        if node.kind() == "structural_expression" {
            if let (Some(name), Some(element)) = (
                node.child_by_field_name("alias"),
                enclosing(node, &["element"]),
            ) {
                scopes.push((
                    element.start_byte(),
                    element.end_byte(),
                    text(name, source).to_owned(),
                ));
            }
        }
        if node.kind() == "attribute_name" {
            let name = text(node, source);
            if let Some(name) = name.strip_prefix('#') {
                if let Some(scope) = enclosing(node, &["statement_block", "document"]) {
                    scopes.push((scope.start_byte(), scope.end_byte(), name.to_owned()));
                }
            } else if let Some(name) = name.strip_prefix("let-") {
                if let Some(scope) = enclosing(node, &["element"]) {
                    scopes.push((scope.start_byte(), scope.end_byte(), name.to_owned()));
                }
            }
        }
        pending.extend(named(node));
    }
    scopes
}

pub(crate) fn angular_inline(
    source: &str,
    path: &Path,
    root: Node,
    bindings: &crate::module_bindings::ModuleBindings,
) -> Result<Option<Scripts>, ParserError> {
    let mut result = Scripts {
        ranges: Vec::new(),
        external: Vec::new(),
        expressions: Vec::new(),
        metadata: serde_json::json!({"format":"angular", "angularTemplateOwners": [], "angularTemplateUrls": [], "formatHasError": false}),
        angular_calls: Vec::new(),
        handlers: Vec::new(),
    };
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if node.kind() == "pair" {
            let object = node.parent().filter(|p| p.kind() == "object");
            let call = object
                .and_then(|o| o.parent())
                .filter(|p| p.kind() == "arguments")
                .and_then(|args| args.parent())
                .filter(|p| p.kind() == "call_expression");
            if let Some(call) =
                call.filter(|call| call.parent().is_some_and(|p| p.kind() == "decorator"))
            {
                let component = call
                    .child_by_field_name("function")
                    .filter(|n| n.kind() == "identifier")
                    .is_some_and(|n| {
                        bindings.imported_value(text(n, source), "Component", "@angular/core")
                    });
                let key = node
                    .child_by_field_name("key")
                    .map(|n| text(n, source).trim_matches(['\'', '"']));
                if component && matches!(key, Some("template" | "templateUrl")) {
                    let mut ancestor = call.parent();
                    let mut class = None;
                    while let Some(node) = ancestor {
                        if matches!(
                            node.kind(),
                            "class_declaration" | "abstract_class_declaration"
                        ) {
                            class = Some(node);
                            break;
                        }
                        if node.kind() == "export_statement" {
                            class = node.child_by_field_name("declaration").filter(|n| {
                                matches!(
                                    n.kind(),
                                    "class_declaration" | "abstract_class_declaration"
                                )
                            });
                            break;
                        }
                        ancestor = node.parent();
                    }
                    let Some(class) = class else { continue };
                    let Some(value) = node
                        .child_by_field_name("value")
                        .filter(|n| matches!(n.kind(), "string" | "template_string"))
                    else {
                        continue;
                    };
                    let content = &source[value.start_byte() + 1..value.end_byte() - 1];
                    // Source escape mapping is a separate proof; never shift ranges by guessing.
                    if content.contains('\\') || content.contains("${") {
                        continue;
                    }
                    let class_range = crate::evidence::SourceRange::declaration(class);
                    let owner = serde_json::json!({"path":path.display().to_string(),"classStartByte":class_range.start,"classEndByte":class_range.end});
                    if key == Some("templateUrl") {
                        result.external.push(content.to_owned());
                        result.metadata["angularTemplateUrls"]
                            .as_array_mut()
                            .unwrap()
                            .push(serde_json::json!({"source":content,"owner":owner}));
                    } else {
                        let range =
                            physical_range(source, value.start_byte() + 1, value.end_byte() - 1);
                        let (calls, errors) = angular_calls(source, path, Some(range))?;
                        result.angular_calls.extend(calls);
                        result.metadata["formatHasError"] =
                            (result.metadata["formatHasError"].as_bool().unwrap() || errors).into();
                        result.metadata["angularTemplateOwners"].as_array_mut().unwrap().push(serde_json::json!({"startByte":range.start_byte,"endByte":range.end_byte,"owner":owner}));
                    }
                }
            }
        }
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor));
    }
    if result.metadata["angularTemplateOwners"]
        .as_array()
        .unwrap()
        .is_empty()
        && result.external.is_empty()
    {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

/// an external template is executable only through a proven
/// original Component decorator, never through an HTML filename convention.
pub fn reconcile_component_templates(
    graph: &mut codegraph::CodeGraph,
) -> Result<usize, ParserError> {
    use codegraph::NodeType;
    use std::collections::HashMap;
    let files: Vec<_> = graph
        .iter_nodes()
        .filter_map(|(id, node)| {
            if node.node_type != NodeType::CodeFile {
                return None;
            }
            let path = node.properties.get_string("path")?;
            let raw = node.properties.get_string("embedded_regions")?;
            let metadata: serde_json::Value = serde_json::from_str(raw).ok()?;
            Some((id, path.to_owned(), node.properties.clone(), metadata))
        })
        .collect();
    let mut owners: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
    for (_, path, _, metadata) in &files {
        for template in metadata["angularTemplateUrls"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(relative) = template["source"].as_str() else {
                continue;
            };
            let Some(target) = crate::mapper::resolve_import_path(Path::new(path), relative) else {
                continue;
            };
            let owner = &template["owner"];
            let valid = owner["path"].as_str() == Some(path.as_str())
                && graph.iter_nodes().any(|(_, node)| {
                    node.node_type == NodeType::Class
                        && node.properties.get_string("path") == Some(path.as_str())
                        && node.properties.get_int("declaration_start_byte")
                            == owner["classStartByte"].as_i64()
                        && node.properties.get_int("declaration_end_byte")
                            == owner["classEndByte"].as_i64()
                });
            if valid {
                owners
                    .entry(target.to_string_lossy().into_owned())
                    .or_default()
                    .push(owner.clone());
            }
        }
    }
    let mut activated = 0;
    for (id, path, properties, metadata) in files {
        let Some(candidates) = metadata["angularCandidateCalls"].as_array() else {
            continue;
        };
        if candidates.is_empty() {
            continue;
        }
        let base = properties
            .get_string("angular_base_unresolved_call_sites")
            .or_else(|| properties.get_string("typescript_original_unresolved_call_sites"))
            .or_else(|| properties.get_string("unresolved_call_sites"))
            .unwrap_or("[]");
        let mut sites: Vec<serde_json::Value> =
            serde_json::from_str(base).map_err(|e| ParserError::GraphError(e.to_string()))?;
        let component_owners = owners.get(&path).cloned().unwrap_or_default();
        if !component_owners.is_empty() {
            for candidate in candidates {
                let mut candidate = candidate.clone();
                candidate["componentOwners"] = serde_json::json!(component_owners);
                candidate["reason"] = "angular_template_receiver_unresolved".into();
                candidate["templateKind"] = "angular".into();
                if !sites
                    .iter()
                    .any(|s| s["callSiteId"] == candidate["callSiteId"])
                {
                    sites.push(candidate);
                    activated += 1;
                }
            }
        }
        let names: Vec<String> = sites
            .iter()
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .collect();
        let raw = serde_json::to_string(&sites).unwrap();
        let props = properties
            .clone()
            .with("angular_base_unresolved_call_sites", base)
            .with("typescript_original_unresolved_call_sites", raw.clone())
            .with("unresolved_call_sites", raw)
            .with("unresolved_calls", names)
            .with("unresolved_count", sites.len() as i64)
            .with(
                "angular_component_owners",
                serde_json::to_string(&component_owners).unwrap(),
            );
        graph
            .update_node_properties(id, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(activated)
}

pub fn resolve_angular_component_calls(
    graph: &mut codegraph::CodeGraph,
) -> Result<usize, ParserError> {
    use codegraph::{EdgeType, NodeType, PropertyMap};
    use std::collections::{HashMap, HashSet};
    let mut desired = HashMap::new();
    let mut updates = Vec::new();
    for (id, node) in graph
        .iter_nodes()
        .filter(|(_, n)| n.node_type == NodeType::CodeFile)
    {
        let Some(raw) = node.properties.get_string("unresolved_call_sites") else {
            continue;
        };
        let Ok(sites) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
            continue;
        };
        let metadata: serde_json::Value = node
            .properties
            .get_string("embedded_regions")
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let mut remaining = Vec::new();
        for site in sites {
            let mut owners = site["componentOwners"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            for template in metadata["angularTemplateOwners"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if template["startByte"]
                    .as_u64()
                    .zip(template["endByte"].as_u64())
                    .zip(site["startByte"].as_u64().zip(site["endByte"].as_u64()))
                    .is_some_and(|((a, b), (start, end))| a <= start && end <= b)
                {
                    owners.push(template["owner"].clone());
                }
            }
            let callee = site["rawCallee"].as_str().unwrap_or("");
            let method = callee.strip_prefix("this.").unwrap_or(callee);
            let mut targets = HashSet::new();
            let mut proven = !owners.is_empty()
                && site["templateScopeBlocked"] != true
                && !method.contains('.')
                && !method.is_empty();
            for owner in &owners {
                let owner_path = owner["path"].as_str();
                let owner_start = owner["classStartByte"].as_i64();
                let class_exists = graph.iter_nodes().any(|(_, n)| {
                    n.node_type == NodeType::Class
                        && n.properties.get_string("path") == owner_path
                        && n.properties.get_int("declaration_start_byte") == owner_start
                        && n.properties.get_int("declaration_end_byte")
                            == owner["classEndByte"].as_i64()
                });
                let candidates: Vec<_> = graph
                    .iter_nodes()
                    .filter_map(|(target, n)| {
                        (n.node_type == NodeType::Function
                            && n.properties.get_string("path") == owner_path
                            && n.properties.get_string("name") == Some(method)
                            && n.properties.get_int("typescript_class_start_byte") == owner_start
                            && n.properties.get_bool("typescript_callable_method") == Some(true)
                            && n.properties.get_bool("typescript_method_static") == Some(false))
                        .then_some(target)
                    })
                    .collect();
                if class_exists && candidates.len() == 1 {
                    targets.insert(candidates[0]);
                } else {
                    proven = false;
                }
            }
            if proven && targets.len() == 1 {
                let Some(site_id) = site["callSiteId"].as_str() else {
                    remaining.push(site);
                    continue;
                };
                let mut props = PropertyMap::new()
                    .with("call_site_id", site_id)
                    .with("resolver", "angular_component_v1")
                    .with("resolver_evidence_version", 1i64)
                    .with("resolution_status", "resolved_static")
                    .with("is_direct", true)
                    .with("binding", method)
                    .with("call_site_callee", callee)
                    .with("call_site_kind", site["kind"].as_str().unwrap_or("call"))
                    .with("component_owners", serde_json::to_string(&owners).unwrap());
                for (key, field) in [
                    ("call_site_start_byte", "startByte"),
                    ("call_site_end_byte", "endByte"),
                    ("call_site_line", "line"),
                    ("call_site_column", "column"),
                    ("call_site_end_line", "endLine"),
                    ("call_site_end_column", "endColumn"),
                    ("call_site_callee_start_byte", "calleeStartByte"),
                    ("call_site_callee_end_byte", "calleeEndByte"),
                ] {
                    let Some(value) = site[field].as_i64() else {
                        proven = false;
                        break;
                    };
                    props = props.with(key, value);
                }
                if proven {
                    desired.insert(
                        (id, site_id.to_owned()),
                        (*targets.iter().next().unwrap(), props),
                    );
                    continue;
                }
            }
            remaining.push(site);
        }
        let names: Vec<_> = remaining
            .iter()
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .collect();
        updates.push((
            id,
            node.properties
                .clone()
                .with(
                    "unresolved_call_sites",
                    serde_json::to_string(&remaining).unwrap(),
                )
                .with("unresolved_calls", names)
                .with("unresolved_count", remaining.len() as i64),
        ));
    }
    let mut retained = HashSet::new();
    let mut stale = Vec::new();
    for (id, edge) in graph.iter_edges().filter(|(_, e)| {
        e.edge_type == EdgeType::Calls
            && e.properties.get_string("resolver") == Some("angular_component_v1")
    }) {
        let key = (
            edge.source_id,
            edge.properties
                .get_string("call_site_id")
                .unwrap_or("")
                .to_owned(),
        );
        if desired
            .get(&key)
            .is_some_and(|(target, _)| *target == edge.target_id)
            && retained.insert(key)
        {
            continue;
        }
        stale.push(id);
    }
    for id in stale {
        graph
            .delete_edge(id)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    let count = desired.len();
    for ((owner, site), (target, props)) in desired {
        if !retained.contains(&(owner, site)) {
            graph
                .add_edge(owner, target, EdgeType::Calls, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }
    }
    for (id, props) in updates {
        graph
            .update_node_properties(id, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(count)
}

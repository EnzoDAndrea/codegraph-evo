// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Descriptive properties of a declaration node (visibility, signature, documentation,
//! parameters, complexity, body prefix), read from its tree-sitter node.

use codegraph_parser_api::{truncate_body_prefix, ComplexityBuilder, ComplexityMetrics};
use tree_sitter::Node;

pub(crate) struct DeclProps {
    pub visibility: String,
    pub signature: String,
    pub doc: Option<String>,
    pub modifiers: Vec<String>,
    pub return_type: Option<String>,
    pub parameters: Vec<String>,
    pub is_test: bool,
    pub complexity: Option<ComplexityMetrics>,
    pub body_prefix: Option<String>,
    /// (element, annotation as written) of the declaration, its parameters and its primary
    /// constructor's parameters (`function` is turned into `method` by the mapper for a member)
    pub annotation_uses: Vec<(String, String)>,
}

fn text(n: Node, src: &[u8]) -> String {
    n.utf8_text(src).unwrap_or("").to_string()
}

fn children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

/// The declaration node with exactly this byte range.
pub(crate) fn node_at<'t>(root: Node<'t>, start: usize, end: usize) -> Option<Node<'t>> {
    let mut n = root.descendant_for_byte_range(start, end)?;
    while n.start_byte() != start || n.end_byte() != end {
        n = n.parent()?;
    }
    while let Some(p) = n.parent() {
        if p.start_byte() == start && p.end_byte() == end && p.kind() != "source_file" {
            n = p;
        } else {
            break;
        }
    }
    Some(n)
}

pub(crate) fn props(n: Node, src: &[u8]) -> DeclProps {
    let modifiers: Vec<String> = children(n)
        .into_iter()
        .filter(|c| c.kind() == "modifiers")
        .flat_map(children)
        .filter(|m| m.kind().ends_with("_modifier") || m.kind() == "annotation")
        .map(|m| text(m, src))
        .collect();
    let visibility = modifiers
        .iter()
        .map(|m| m.to_lowercase())
        .find(|m| ["public", "private", "protected", "internal"].iter().any(|v| m.contains(v)))
        .unwrap_or_else(|| "public".to_string());
    let kids = children(n);
    let mut return_type = None;
    let mut colon = false;
    for c in &kids {
        if c.kind() == ":" {
            colon = true;
        } else if colon && matches!(c.kind(), "user_type" | "nullable_type" | "type_identifier") {
            let t = text(*c, src);
            return_type = (t != "Unit").then_some(t);
            break;
        }
    }
    let parameters = kids
        .iter()
        .filter(|c| c.kind() == "function_value_parameters")
        .flat_map(|p| children(*p))
        .filter(|p| p.kind() == "parameter")
        .filter_map(|p| children(p).into_iter().find(|c| c.kind() == "simple_identifier").map(|c| text(c, src)))
        .collect();
    let doc = n.prev_sibling().filter(|p| p.kind() == "multiline_comment").map(|p| text(p, src)).filter(|c| c.starts_with("/**"));
    let is_test = modifiers.iter().any(|m| m.contains("@Test") || m.contains("@org.junit") || m.contains("@ParameterizedTest"));
    let body = kids.iter().find(|c| matches!(c.kind(), "function_body" | "class_body" | "enum_class_body")).copied();
    let complexity = body.filter(|b| b.kind() == "function_body").map(|b| {
        let mut builder = ComplexityBuilder::new();
        complexity(b, &mut builder);
        builder.build()
    });
    let body_prefix = body.and_then(|b| b.utf8_text(src).ok()).filter(|t| !t.is_empty()).map(|t| truncate_body_prefix(t).to_string());
    let own_name = || {
        kids.iter()
            .find(|c| matches!(c.kind(), "simple_identifier" | "type_identifier" | "variable_declaration"))
            .map(|c| {
                let t = text(*c, src);
                t.split(':').next().unwrap_or("").trim().to_owned()
            })
            .unwrap_or_default()
    };
    let element = match n.kind() {
        "class_declaration" | "object_declaration" | "companion_object" => "type".to_owned(),
        "property_declaration" => format!("field:{}", own_name()),
        _ => "function".to_owned(),
    };
    let mut annotation_uses: Vec<(String, String)> =
        modifiers.iter().filter(|m| m.starts_with('@')).map(|m| (element.clone(), m.clone())).collect();
    // parameters: `fun f(@A x: Int)` (parameter_modifiers precede their parameter) and `class C(@A val x: Int)`
    let mut lists: Vec<Node> = Vec::new();
    for c in &kids {
        match c.kind() {
            "function_value_parameters" | "class_parameters" => lists.push(*c),
            // `class C(@A val x: Int)`: the class parameters are children of the primary constructor (some grammar
            // versions wrap them in `class_parameters`)
            "primary_constructor" => {
                lists.push(*c);
                lists.extend(children(*c).into_iter().filter(|x| x.kind() == "class_parameters"));
            }
            _ => {}
        }
    }
    // a class's properties are not graph nodes: their annotations belong to the class (`field:<name>`)
    if element == "type" {
        if let Some(body) = kids.iter().find(|c| matches!(c.kind(), "class_body" | "enum_class_body")) {
            for property in children(*body).into_iter().filter(|c| c.kind() == "property_declaration") {
                let name = children(property)
                    .into_iter()
                    .find(|c| c.kind() == "variable_declaration")
                    .and_then(|v| children(v).into_iter().find(|c| c.kind() == "simple_identifier"))
                    .map(|c| text(c, src))
                    .unwrap_or_default();
                for a in children(property).into_iter().filter(|c| c.kind() == "modifiers").flat_map(children).filter(|m| m.kind() == "annotation") {
                    annotation_uses.push((format!("field:{name}"), text(a, src)));
                }
            }
        }
    }
    for list in lists {
        let mut pending: Vec<String> = Vec::new();
        for c in children(list) {
            match c.kind() {
                "parameter_modifiers" => pending.extend(children(c).into_iter().filter(|m| m.kind() == "annotation").map(|m| text(m, src))),
                "parameter" | "class_parameter" => {
                    let name = children(c).into_iter().find(|x| x.kind() == "simple_identifier").map(|x| text(x, src)).unwrap_or_default();
                    let own: Vec<String> = children(c)
                        .into_iter()
                        .filter(|x| matches!(x.kind(), "modifiers" | "parameter_modifiers"))
                        .flat_map(children)
                        .filter(|m| m.kind() == "annotation")
                        .map(|m| text(m, src))
                        .collect();
                    let kind = if c.kind() == "class_parameter" { "field" } else { "parameter" };
                    for a in pending.drain(..).chain(own) {
                        annotation_uses.push((format!("{kind}:{name}"), a));
                    }
                }
                _ => {}
            }
        }
    }
    DeclProps {
        visibility,
        signature: text(n, src).lines().next().unwrap_or("").to_string(),
        doc,
        modifiers,
        return_type,
        parameters,
        is_test,
        complexity,
        body_prefix,
        annotation_uses,
    }
}

fn complexity(node: Node, builder: &mut ComplexityBuilder) {
    match node.kind() {
        "if_expression" => {
            builder.add_branch();
            builder.enter_scope();
            if children(node).iter().any(|c| c.kind() == "else") {
                builder.add_branch();
            }
        }
        "when_expression" => builder.enter_scope(),
        "when_entry" | "elvis_expression" => builder.add_branch(),
        "for_statement" | "while_statement" | "do_while_statement" => {
            builder.add_loop();
            builder.enter_scope();
        }
        "catch_block" | "finally_block" => builder.add_exception_handler(),
        "conjunction_expression" | "disjunction_expression" => builder.add_logical_operator(),
        _ => {}
    }
    for c in children(node) {
        complexity(c, builder);
    }
    if matches!(node.kind(), "if_expression" | "when_expression" | "for_statement" | "while_statement" | "do_while_statement") {
        builder.exit_scope();
    }
}

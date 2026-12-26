// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: moves the complexity metrics of the original visitor.rs into
//   their own module and adapts them to the new PHP model.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Cyclomatic complexity of a PHP function or method body (the rules of the previous
//! visitor, unchanged).

use codegraph_parser_api::{ComplexityBuilder, ComplexityMetrics};
use tree_sitter::Node;

pub(crate) fn of_body(body: Node, source: &[u8]) -> ComplexityMetrics {
    let mut builder = ComplexityBuilder::new();
    visit(body, source, &mut builder);
    builder.build()
}

fn visit(node: Node, source: &[u8], builder: &mut ComplexityBuilder) {
    match node.kind() {
        "if_statement" | "else_if_clause" => {
            builder.add_branch();
            builder.enter_scope();
        }
        "else_clause" | "switch_case" | "case_statement" | "switch_default_case" | "default_statement"
        | "conditional_expression" | "match_conditional_expression" => builder.add_branch(),
        "switch_statement" => builder.enter_scope(),
        "for_statement" | "while_statement" | "do_statement" | "foreach_statement" => {
            builder.add_loop();
            builder.enter_scope();
        }
        "binary_expression" => {
            if let Some(op) = node.child_by_field_name("operator") {
                if matches!(op.utf8_text(source).unwrap_or(""), "&&" | "||" | "and" | "or") {
                    builder.add_logical_operator();
                }
            }
        }
        "catch_clause" | "finally_clause" => {
            builder.add_exception_handler();
            builder.enter_scope();
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        visit(child, source, builder);
    }
    if matches!(
        node.kind(),
        "if_statement" | "else_if_clause" | "for_statement" | "while_statement" | "do_statement" | "foreach_statement"
            | "switch_statement" | "catch_clause" | "finally_clause"
    ) {
        builder.exit_scope();
    }
}

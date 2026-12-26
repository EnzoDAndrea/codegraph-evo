// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! classify original shared header syntax.
use tree_sitter::{Node, Parser};

/// C-compatible headers retain C; comments, literals and extern "C" alone do
/// not establish C++. This is a syntax selector, not macro evaluation.
pub fn has_cpp_syntax(source: &str) -> bool {
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .is_err()
    {
        return false;
    }
    let Some(tree) = parser.parse(source, None) else {
        return false;
    };
    // a macro before a declaration of C (`__attribute_cold__ T* f(void);`) can make the recovery of the
    // grammar read a member function: the header is judged without them
    let without = codegraph_parser_api::cfamily_attributes::reparse_without_macros(source, &tree, &mut parser);
    let (source, tree) = without.as_ref().map_or((source, tree.clone()), |(text, tree)| (text.as_str(), tree.clone()));
    fn marker(node: Node, complete: bool) -> bool {
        if matches!(
            node.kind(),
            "comment"
                | "string_literal"
                | "char_literal"
                | "preproc_arg"
                | "attribute_specifier"
                | "attribute_declaration"
        ) {
            return false;
        }
        if node.kind() == "enum_specifier"
            && (0..node.child_count()).any(|i| node.child(i).is_some_and(|c| c.kind() == "class"))
        {
            return true;
        }
        if node.kind() == "access_specifier" && !node.has_error() {
            return true;
        }
        if node.kind() == "function_definition" {
            let mut parent = node.parent();
            while let Some(p) = parent {
                if matches!(
                    p.kind(),
                    "class_specifier" | "struct_specifier" | "union_specifier"
                ) {
                    return true;
                }
                if p.kind() == "translation_unit" {
                    break;
                }
                parent = p.parent();
            }
        }
        if node.kind() == "field_declaration" {
            let mut cursor = node.walk();
            for d in node.children_by_field_name("declarator", &mut cursor) {
                if d.kind() == "function_declarator"
                    && d.child_by_field_name("declarator")
                        .is_some_and(|name| name.kind() != "parenthesized_declarator")
                {
                    return true;
                }
            }
        }
        if matches!(node.kind(), "namespace_definition" | "class_specifier") {
            if node.child_by_field_name("body").is_some()
                || (complete && node.child_by_field_name("name").is_some())
            {
                return true;
            }
        }
        if matches!(
            node.kind(),
            "template_declaration"
                | "template_type"
                | "template_function"
                | "reference_declarator"
                | "qualified_identifier"
                | "lambda_expression"
                | "new_expression"
                | "delete_expression"
                | "operator_name"
                | "operator_cast"
                | "namespace_alias_definition"
                | "using_declaration"
                | "alias_declaration"
                | "raw_string_literal"
                | "user_defined_literal"
                | "optional_parameter_declaration"
                | "default_method_clause"
                | "delete_method_clause"
        ) {
            return true;
        }
        let mut cursor = node.walk();
        let found = node
            .named_children(&mut cursor)
            .any(|child| marker(child, complete));
        found
    }
    marker(tree.root_node(), !tree.root_node().has_error())
}

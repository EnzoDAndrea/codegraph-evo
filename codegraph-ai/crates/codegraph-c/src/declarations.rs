// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! `typedef` aliases and bodyless function
//! declarations (prototypes, `extern` declarations) at file scope, as searchable symbols. They are mapped after
//! every in-file resolution and never enter a name -> node map: no call or reference targets them.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::ParserError;
use std::path::Path;
use tree_sitter::Node;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclarationKind {
    /// `typedef T Name;` (including function pointer typedefs)
    TypeAlias,
    /// `T name(params);`, `extern T name(params);`
    Prototype,
}

pub(crate) struct Declaration {
    pub kind: DeclarationKind,
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    pub is_static: bool,
    pub is_extern: bool,
}

fn text(n: Node<'_>, s: &[u8]) -> String {
    n.utf8_text(s).unwrap_or("").to_owned()
}

/// The declared type name of a `typedef` declarator (`Alias`, `*Ptr`, `(*Callback)(int)`, `Array[4]`).
fn typedef_name(n: Node<'_>, s: &[u8]) -> Option<String> {
    match n.kind() {
        "type_identifier" | "primitive_type" => Some(text(n, s)),
        "pointer_declarator" | "array_declarator" | "function_declarator" | "parenthesized_declarator"
        | "attributed_declarator" => {
            if let Some(inner) = n.child_by_field_name("declarator") {
                return typedef_name(inner, s);
            }
            let mut c = n.walk();
            let found = n.named_children(&mut c).find_map(|x| typedef_name(x, s));
            found
        }
        _ => None,
    }
}

/// The function name of a prototype declarator: a `function_declarator` naming an identifier, possibly under
/// pointer return declarators. A function pointer variable (`int (*fp)(int);`) is not a prototype.
fn prototype_name(n: Node<'_>, s: &[u8]) -> Option<String> {
    match n.kind() {
        "function_declarator" => n
            .child_by_field_name("declarator")
            .filter(|d| d.kind() == "identifier")
            .map(|d| text(d, s)),
        "pointer_declarator" | "attributed_declarator" => {
            n.child_by_field_name("declarator").and_then(|d| prototype_name(d, s))
        }
        _ => None,
    }
}

fn has_storage(n: Node<'_>, s: &[u8], class: &str) -> bool {
    let mut c = n.walk();
    let found = n
        .children(&mut c)
        .any(|x| x.kind() == "storage_class_specifier" && x.utf8_text(s).is_ok_and(|t| t == class));
    found
}

fn signature(n: Node<'_>, s: &[u8]) -> String {
    text(n, s).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// File-scope declarations of the original source (function bodies are never entered).
pub(crate) fn collect(root: Node<'_>, s: &[u8]) -> Vec<Declaration> {
    let mut out = Vec::new();
    walk(root, s, &mut out);
    out
}

fn walk(n: Node<'_>, s: &[u8], out: &mut Vec<Declaration>) {
    match n.kind() {
        "function_definition" | "compound_statement" => {}
        "type_definition" => {
            let mut c = n.walk();
            for d in n.children_by_field_name("declarator", &mut c) {
                if let Some(name) = typedef_name(d, s) {
                    out.push(Declaration {
                        kind: DeclarationKind::TypeAlias,
                        name,
                        line_start: n.start_position().row + 1,
                        line_end: n.end_position().row + 1,
                        signature: signature(n, s),
                        is_static: false,
                        is_extern: false,
                    });
                }
            }
        }
        "declaration" => {
            let mut c = n.walk();
            for d in n.children_by_field_name("declarator", &mut c) {
                if let Some(name) = prototype_name(d, s) {
                    out.push(Declaration {
                        kind: DeclarationKind::Prototype,
                        name,
                        line_start: n.start_position().row + 1,
                        line_end: n.end_position().row + 1,
                        signature: signature(n, s),
                        is_static: has_storage(n, s, "static"),
                        is_extern: has_storage(n, s, "extern"),
                    });
                }
            }
        }
        _ => {
            let mut c = n.walk();
            for x in n.named_children(&mut c) {
                walk(x, s, out);
            }
        }
    }
}

/// Map the declarations as nodes contained in the file: `Type` for aliases, `Function` with `is_signature` for
/// prototypes. Called after every in-file resolution of the file.
pub(crate) fn map(
    declarations: &[Declaration],
    graph: &mut CodeGraph,
    path: &Path,
    file: NodeId,
) -> Result<(), ParserError> {
    for d in declarations {
        let mut props = PropertyMap::new()
            .with("name", d.name.clone())
            .with("qualified_name", d.name.clone())
            .with("path", path.display().to_string())
            .with("language", "c")
            .with("signature", d.signature.clone())
            .with("line_start", d.line_start as i64)
            .with("line_end", d.line_end as i64)
            .with("references_tracked", false);
        let node_type = match d.kind {
            DeclarationKind::TypeAlias => {
                props = props.with("visibility", "public").with("type_kind", "typedef");
                NodeType::Type
            }
            DeclarationKind::Prototype => {
                props = props
                    .with("visibility", if d.is_static { "private" } else { "public" })
                    .with("is_static", d.is_static)
                    .with("is_signature", true);
                if d.is_extern {
                    props = props.with("is_extern", true);
                }
                NodeType::Function
            }
        };
        let id = graph
            .add_node(node_type, props)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        graph
            .add_edge(file, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}

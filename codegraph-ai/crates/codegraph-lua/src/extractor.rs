// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces CodeIR extraction with a LuaIR holding a model of
//   bindings and per-function properties (qualified name, signature, parameters, doc, complexity, body prefix).
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Lua source code

use codegraph_parser_api::{truncate_body_prefix, ComplexityBuilder, ComplexityMetrics, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::{Node, Parser};

use crate::model::{analyze, Base, Binding, Model};

/// Descriptive properties of a named function's node.
pub(crate) struct FunctionProps {
    /// the simple name (`run` for `function M.run()` and `function M:run()`).
    pub name: String,
    /// the Lua path of the binding (`run`, `M.run`, `M.a.run`), never a file or a line.
    pub qualified: String,
    pub signature: String,
    pub local: bool,
    pub line_end: usize,
    pub parameters: Vec<String>,
    pub doc: Option<String>,
    pub complexity: Option<ComplexityMetrics>,
    pub body_prefix: Option<String>,
}

/// file entity, the facts of the file and the properties of its named
/// functions (anonymous functions have no node).
pub(crate) struct LuaIR {
    pub module: ModuleEntity,
    pub model: Model,
    pub props: Vec<Option<FunctionProps>>,
    pub source: String,
}

fn text(n: Node, src: &[u8]) -> String {
    n.utf8_text(src).unwrap_or("").to_string()
}

fn complexity(node: Node, src: &[u8], builder: &mut ComplexityBuilder) {
    match node.kind() {
        "if_statement" => {
            builder.add_branch();
            builder.enter_scope();
        }
        "elseif_statement" | "else_statement" => builder.add_branch(),
        "for_statement" | "for_generic_statement" | "while_statement" | "repeat_statement" => {
            builder.add_loop();
            builder.enter_scope();
        }
        "binary_expression" => {
            let t = text(node, src);
            if t.contains(" and ") || t.contains(" or ") {
                builder.add_logical_operator();
            }
        }
        _ => {}
    }
    let mut c = node.walk();
    for child in node.children(&mut c) {
        complexity(child, src, builder);
    }
    if matches!(node.kind(), "if_statement" | "for_statement" | "for_generic_statement" | "while_statement" | "repeat_statement") {
        builder.exit_scope();
    }
}

/// The function node whose `function` keyword starts at `start`.
fn function_node(root: Node, start: usize) -> Option<Node> {
    let kw = root.descendant_for_byte_range(start, start + "function".len())?;
    let mut n = kw;
    while !matches!(n.kind(), "function_declaration" | "function_definition") {
        n = n.parent()?;
    }
    Some(n)
}

fn props(model: &Model, i: usize, root: Node, src: &[u8]) -> Option<FunctionProps> {
    let f = &model.functions[i];
    let local_name = |pos: usize| model.locals.iter().find(|l| l.pos == pos).map(|l| l.name.clone());
    let (name, qualified) = match &f.binding {
        Binding::Local { pos, .. } => {
            let name = local_name(*pos)?;
            (name.clone(), name)
        }
        Binding::Global { name } => (name.clone(), name.clone()),
        Binding::Field { target: Some(t) } => {
            let base = match &t.base {
                Base::Local(p) => local_name(*p)?,
                Base::Global(g) => g.clone(),
            };
            let name = t.keys.last().cloned().unwrap_or_else(|| base.clone());
            (name, std::iter::once(base).chain(t.keys.iter().cloned()).collect::<Vec<_>>().join("."))
        }
        _ => return None,
    };
    let node = function_node(root, f.span.0)?;
    let local = matches!(f.binding, Binding::Local { .. });
    let body = node.child_by_field_name("body");
    let parameters = node
        .child_by_field_name("parameters")
        .map(|p| {
            let mut c = p.walk();
            let names: Vec<String> = p.named_children(&mut c).filter(|c| c.kind() == "identifier").map(|c| text(c, src)).collect();
            names
        })
        .unwrap_or_default();
    let doc = node.prev_sibling().filter(|p| p.kind() == "comment").map(|p| text(p, src));
    Some(FunctionProps {
        name,
        qualified,
        signature: text(node, src).lines().next().unwrap_or("").to_string(),
        local,
        line_end: node.end_position().row + 1,
        parameters,
        doc,
        complexity: body.map(|b| {
            let mut builder = ComplexityBuilder::new();
            complexity(b, src, &mut builder);
            builder.build()
        }),
        body_prefix: body.and_then(|b| b.utf8_text(src).ok()).filter(|t| !t.is_empty()).map(|t| truncate_body_prefix(t).to_string()),
    })
}

/// Extract code entities and relationships from Lua source code
pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<LuaIR, ParserError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_lua::LANGUAGE.into())
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
    let root = tree.root_node();
    let model = analyze(root, source.as_bytes());
    let props = (0..model.functions.len()).map(|i| props(&model, i, root, source.as_bytes())).collect();
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "lua".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    Ok(LuaIR { module, model, props, source: source.to_string() })
}

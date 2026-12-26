// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces visitor extraction with an RIR holding source model,
//   DESCRIPTION or NAMESPACE metadata, and adds R Markdown chunk extraction.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for R source code and R package metadata.

use codegraph_parser_api::{ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::model::{analyze, Model};
use crate::package::{description, namespace, Description, Namespace};

/// what one file contributes.
pub(crate) enum Content {
    Source(Model),
    Description(Description),
    Namespace(Namespace),
}

pub(crate) struct RIR {
    pub module: ModuleEntity,
    pub content: Content,
    /// source text (body_prefix and doc of declarations).
    pub source: String,
}

/// R Markdown: only the code of the ```{r …} chunks, other lines blanked (same lines).
fn rmd_code(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_chunk = false;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let fence = trimmed.starts_with("```");
        let opens = fence && trimmed.trim_start_matches('`').trim_start().starts_with("{r") && {
            let rest = trimmed.trim_start_matches('`').trim_start();
            matches!(rest.as_bytes().get(2), Some(b' ' | b',' | b'}'))
        };
        let code = in_chunk && !fence;
        if opens {
            in_chunk = true;
        } else if in_chunk && fence {
            in_chunk = false;
        }
        if code {
            out.push_str(line);
        } else if line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// where R's parser rejects the code: a node tree-sitter-r marks ERROR or MISSING, or two
/// expressions of the program or of a `{}` block with neither a newline nor `;` between them (R's
/// `exprlist: expr | exprlist ';' expr | exprlist '\n' expr`; the grammar accepts `f(x){1}`).
fn syntax_error(root: tree_sitter::Node, code: &[u8]) -> Option<(usize, usize, String)> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.is_error() || n.is_missing() {
            let p = n.start_position();
            let what = if n.is_missing() { format!("missing {}", n.kind()) } else { "unexpected input".to_string() };
            return Some((p.row + 1, p.column, what));
        }
        if matches!(n.kind(), "program" | "braced_expression") {
            let mut cursor = n.walk();
            let expressions: Vec<_> = n.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
            for pair in expressions.windows(2) {
                let between = &code[pair[0].end_byte()..pair[1].start_byte()];
                if !between.contains(&b'\n') && !between.contains(&b';') {
                    let p = pair[1].start_position();
                    return Some((p.row + 1, p.column, "unexpected expression after another on the same line".to_string()));
                }
            }
        }
        let mut cursor = n.walk();
        let children: Vec<_> = n.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    None
}

pub(crate) fn extract(source: &str, file_path: &Path, _config: &ParserConfig) -> Result<RIR, ParserError> {
    let module = ModuleEntity {
        name: file_path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string(),
        path: file_path.display().to_string(),
        language: "r".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    };
    let file_name = file_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let content = match file_name {
        "DESCRIPTION" => Content::Description(description(source)),
        "NAMESPACE" => Content::Namespace(namespace(source)),
        _ => {
            let code = if file_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rmd")) { rmd_code(source) } else { source.to_owned() };
            let mut parser = Parser::new();
            parser
                .set_language(&crate::ts_r::language())
                .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;
            let tree = parser
                .parse(&code, None)
                .ok_or_else(|| ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string()))?;
            if let Some((line, column, message)) = syntax_error(tree.root_node(), code.as_bytes()) {
                return Err(ParserError::SyntaxError(file_path.to_path_buf(), line, column, message));
            }
            Content::Source(analyze(tree.root_node(), code.as_bytes()))
        }
    };
    Ok(RIR { module, content, source: source.to_string() })
}

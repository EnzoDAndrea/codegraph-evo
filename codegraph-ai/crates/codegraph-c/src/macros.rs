// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! every `#define` of a C file as a search-only
//! `Generic` symbol contained by the file, with the same properties as in C++. The directives are read
//! from the original text by a lexical scan (comments and string/character literals skipped, `\` continuations
//! joined). The nodes are mapped after every in-file resolution and never enter a name -> node map: no call or
//! reference targets them.
use codegraph::{CodeGraph, EdgeType, NodeId, NodeType, PropertyMap};
use codegraph_parser_api::ParserError;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MacroSymbol {
    pub name: String,
    /// `#define NAME(` (no space before the parenthesis)
    pub function_like: bool,
    /// the parameters of a function-like macro (`...` included)
    pub parameters: Vec<String>,
    pub line_start: usize,
    /// the last line of the directive (continuations included)
    pub line_end: usize,
}

impl MacroSymbol {
    /// `#define NAME` or `#define NAME(a, b)`, the replacement list left out
    pub fn signature(&self) -> String {
        if self.function_like {
            format!("#define {}({})", self.name, self.parameters.join(", "))
        } else {
            format!("#define {}", self.name)
        }
    }
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn trim_start(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|b| *b != b' ' && *b != b'\t').unwrap_or(s.len());
    &s[start..]
}

/// The byte ranges of the preprocessor directives of `s` (from the `#` to the end of the line, continuations and
/// block comments spanning lines included), outside comments and literals.
fn directives(s: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    // only blanks since the start of the line
    let mut line_start = true;
    while i < s.len() {
        let b = s[i];
        if s[i..].starts_with(b"//") {
            while i < s.len() && s[i] != b'\n' {
                if s[i] == b'\\' && s.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                i += 1;
            }
            continue;
        }
        if s[i..].starts_with(b"/*") {
            i = s[i + 2..].windows(2).position(|w| w == b"*/").map_or(s.len(), |p| i + 2 + p + 2);
            continue;
        }
        if b == b'"' || b == b'\'' {
            i += 1;
            while i < s.len() && s[i] != b && s[i] != b'\n' {
                if s[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(s.len());
            line_start = false;
            continue;
        }
        if b == b'#' && line_start {
            let start = i;
            while i < s.len() && s[i] != b'\n' {
                if s[i] == b'\\' && s.get(i + 1) == Some(&b'\n') {
                    i += 1;
                } else if s[i..].starts_with(b"/*") {
                    i = s[i + 2..].windows(2).position(|w| w == b"*/").map_or(s.len(), |p| i + 2 + p + 1);
                }
                i += 1;
            }
            out.push((start, i.min(s.len())));
            continue;
        }
        if b == b'\n' {
            line_start = true;
        } else if b != b' ' && b != b'\t' && b != b'\r' {
            line_start = false;
        }
        i += 1;
    }
    out
}

/// Every `#define` directive of the source, in source order.
pub(crate) fn macro_symbols(source: &str) -> Vec<MacroSymbol> {
    let bytes = source.as_bytes();
    let line_of = |at: usize| bytes[..at].iter().filter(|b| **b == b'\n').count() + 1;
    let mut out = Vec::new();
    for (start, end) in directives(bytes) {
        let line: Vec<u8> = bytes[start..end]
            .split(|b| *b == b'\n')
            .map(|l| l.strip_suffix(b"\\").unwrap_or(l).to_vec())
            .collect::<Vec<_>>()
            .join(&b' ');
        let rest = trim_start(&line[1..]);
        let Some(rest) = rest.strip_prefix(b"define") else { continue };
        if !rest.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            continue;
        }
        let rest = trim_start(rest);
        let name_end = rest.iter().position(|b| !is_ident(*b)).unwrap_or(rest.len());
        if name_end == 0 || rest[0].is_ascii_digit() {
            continue;
        }
        let name = String::from_utf8_lossy(&rest[..name_end]).into_owned();
        let function_like = rest.get(name_end) == Some(&b'(');
        let mut parameters = Vec::new();
        if function_like {
            let list = &rest[name_end + 1..];
            let close = list.iter().position(|b| *b == b')').unwrap_or(list.len());
            parameters = String::from_utf8_lossy(&list[..close])
                .split(',')
                .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|p| !p.is_empty())
                .collect();
        }
        let last = bytes[start..end].iter().rposition(|b| *b != b'\n' && *b != b'\r').map_or(start, |p| start + p);
        out.push(MacroSymbol { name, function_like, parameters, line_start: line_of(start), line_end: line_of(last) });
    }
    out
}

/// Map the macros as `Generic` nodes contained by the file (after every in-file resolution of the file).
pub(crate) fn map(macros: &[MacroSymbol], graph: &mut CodeGraph, path: &Path, file: NodeId) -> Result<(), ParserError> {
    for definition in macros {
        let mut props = PropertyMap::new()
            .with("name", definition.name.clone())
            .with("qualified_name", definition.name.clone())
            .with("path", path.display().to_string())
            .with("language", "c")
            .with("c_kind", "macro")
            .with("macro_kind", if definition.function_like { "function" } else { "object" })
            .with("signature", definition.signature())
            .with("line_start", definition.line_start as i64)
            .with("line_end", definition.line_end as i64)
            .with("visibility", "public")
            .with("is_macro", true)
            .with("references_tracked", false);
        if definition.function_like {
            props = props.with("parameters", definition.parameters.clone());
        }
        let id = graph.add_node(NodeType::Generic, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
        graph
            .add_edge(file, id, EdgeType::Contains, PropertyMap::new())
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}

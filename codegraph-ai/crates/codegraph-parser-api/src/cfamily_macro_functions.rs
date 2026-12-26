// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the functions a macro of the file defines where
//! it is used at namespace scope, with a name given as an argument (`DEF_WRAP(exists, bool)`). The function is at the line of the
//! use; its body belongs to the macro and gives no calls. C: the same, `DEF(a, b)` alone at file scope.
use crate::cfamily_attributes::{balanced, significant_tokens};
use tree_sitter::{Node, Parser};

/// A function definition written out from one use of a macro.
pub struct Expanded {
    pub text: String,
    /// the bytes of the use
    pub start: usize,
    pub end: usize,
}

struct Definition<'a> {
    name: &'a str,
    parameters: Vec<&'a str>,
    body: String,
}

fn ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The function-like macros of the file whose replacement holds a body; one defined twice is left out.
fn definitions(source: &str) -> Vec<Definition<'_>> {
    let mut out: Vec<Definition> = Vec::new();
    let mut twice: Vec<&str> = Vec::new();
    let mut from = 0;
    while from < source.len() {
        let mut end = source[from..].find('\n').map_or(source.len(), |i| from + i);
        let line = source[from..end].trim_start();
        let define = line.strip_prefix('#').map(str::trim_start).and_then(|l| l.strip_prefix("define")).filter(|l| l.starts_with([' ', '\t']));
        if define.is_some() {
            while source[..end].trim_end_matches('\r').ends_with('\\') && end < source.len() {
                end = source[end + 1..].find('\n').map_or(source.len(), |i| end + 1 + i);
            }
            let whole = source[from..end].trim_start().trim_start_matches('#').trim_start().trim_start_matches("define").trim_start();
            let name = &whole[..whole.find(|c| !ident(c)).unwrap_or(whole.len())];
            if let Some((parameters, body)) = whole[name.len()..].strip_prefix('(').and_then(|r| r.split_once(')')) {
                if out.iter().any(|d| d.name == name) {
                    twice.push(name);
                } else if body.contains('{') && body.contains('(') {
                    out.push(Definition {
                        name,
                        parameters: parameters.split(',').map(str::trim).filter(|p| !p.is_empty()).collect(),
                        body: body.replace("\\\r\n", " ").replace("\\\n", " "),
                    });
                }
            }
        }
        from = end + 1;
    }
    out.retain(|d| !twice.contains(&d.name));
    out
}

/// The arguments of `NAME(a, b)`.
fn arguments(written: &str) -> Option<Vec<&str>> {
    let inner = written.split_once('(')?.1.rsplit_once(')')?.0;
    let (mut depth, mut from, mut out) = (0i32, 0, Vec::new());
    for (i, c) in inner.char_indices() {
        match c {
            '(' | '<' | '{' | '[' => depth += 1,
            ')' | '>' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(inner[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(inner[from..].trim());
    Some(out)
}

fn substitute(d: &Definition, given: &[&str]) -> String {
    let mut out = String::new();
    let mut rest = d.body.as_str();
    while let Some(c) = rest.chars().next() {
        if ident(c) {
            let end = rest.find(|c| !ident(c)).unwrap_or(rest.len());
            let word = &rest[..end];
            out.push_str(d.parameters.iter().position(|p| *p == word).and_then(|i| given.get(i)).copied().unwrap_or(word));
            rest = &rest[end..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    // `a ## b`
    while let Some(at) = out.find("##") {
        let head = out[..at].trim_end().len();
        let tail = at + 2 + (out[at + 2..].len() - out[at + 2..].trim_start().len());
        out.replace_range(head..tail, "");
    }
    out.trim().to_owned()
}

/// The uses, at file scope, of the function-like macros of a C file.
pub fn file_scope_uses(source: &str) -> Vec<(usize, usize)> {
    let definitions = definitions(source);
    if definitions.is_empty() {
        return Vec::new();
    }
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let (mut depth, mut out) = (0i32, Vec::new());
    for (k, (start, end, kind)) in tokens.iter().enumerate() {
        match kind {
            b'{' => depth += 1,
            b'}' => depth = (depth - 1).max(0),
            b'a' if depth == 0 && tokens.get(k + 1).is_some_and(|t| t.2 == b'(') && (k == 0 || matches!(tokens[k - 1].2, b';' | b'}' | b'#' | b')')) => {
                if definitions.iter().any(|d| d.name == &source[*start..*end]) {
                    if let Some(close) = balanced(b, tokens[k + 1].0, b'(', b')') {
                        out.push((*start, close));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The functions the uses `ranges` of the file's macros define.
pub fn expanded(source: &str, ranges: &[(usize, usize)], parser: &mut Parser) -> Vec<Expanded> {
    let definitions = definitions(source);
    let mut out = Vec::new();
    if definitions.is_empty() {
        return out;
    }
    for &(start, end) in ranges {
        let written = &source[start..end];
        let name = &written[..written.find(|c| !ident(c)).unwrap_or(written.len())];
        let Some(d) = definitions.iter().find(|d| d.name == name) else { continue };
        let Some(given) = arguments(written).filter(|a| a.len() == d.parameters.len()) else { continue };
        let text = substitute(d, &given);
        let Some(tree) = parser.parse(&text, None).filter(|t| !t.root_node().has_error()) else { continue };
        let root = tree.root_node();
        let mut c = root.walk();
        for f in root.named_children(&mut c).filter(|n| n.kind() == "function_definition") {
            // the name comes from an argument
            let named = f.child_by_field_name("declarator").and_then(declared_name).and_then(|n| n.utf8_text(text.as_bytes()).ok());
            if named.is_some_and(|n| given.iter().any(|g| !g.is_empty() && g.chars().all(ident) && n.contains(g))) {
                out.push(Expanded { text: text[f.start_byte()..f.end_byte()].to_owned(), start, end });
            }
        }
    }
    out
}

fn declared_name(n: Node) -> Option<Node> {
    match n.kind() {
        "identifier" => Some(n),
        "function_declarator" | "pointer_declarator" => declared_name(n.child_by_field_name("declarator")?),
        "reference_declarator" => declared_name(n.named_child(0)?),
        _ => None,
    }
}

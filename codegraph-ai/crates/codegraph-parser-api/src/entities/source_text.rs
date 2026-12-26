// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! embedding text of declarations
//! for parsers whose model knows declarations by their lines.

use super::function::truncate_body_prefix;
use codegraph::PropertyMap;

/// Comment syntax of a language: line markers (a line starting, after blanks, with one of
/// them) and block delimiters.
pub struct CommentSyntax<'a> {
    pub line: &'a [&'a str],
    pub block: &'a [(&'a str, &'a str)],
}

/// `body_prefix` of a declaration spanning lines `line_start..=line_end` (1-based):
/// the text of those lines, truncated as every parser does; `None` when empty.
pub fn body_prefix_of_lines(source: &str, line_start: usize, line_end: usize) -> Option<String> {
    if line_start == 0 || line_end < line_start {
        return None;
    }
    let text: Vec<&str> = source.lines().skip(line_start - 1).take(line_end - line_start + 1).collect();
    let text = text.join("\n");
    let text = text.trim();
    (!text.is_empty()).then(|| truncate_body_prefix(text).to_string())
}

/// `doc` of a declaration starting at `line_start` (1-based): the comment lines (or one
/// block comment) immediately above it, no blank line in between.
pub fn leading_comment(source: &str, line_start: usize, syntax: &CommentSyntax) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    if line_start < 2 || line_start - 1 > lines.len() {
        return None;
    }
    let mut i = line_start - 1; // index of the line above (0-based: line_start - 2)
    let above = lines[i - 1].trim();
    // a block comment ending right above
    for (open, close) in syntax.block {
        if above.ends_with(close) {
            let mut j = i - 1;
            loop {
                // On the closing line the opening must precede the closing delimiter.
                let text = if j == i - 1 { &above[..above.len() - close.len()] } else { lines[j] };
                if text.contains(open) {
                    let text = lines[j..i].join("\n");
                    return Some(text.trim().to_string());
                }
                if j == 0 {
                    return None;
                }
                j -= 1;
            }
        }
    }
    let mut start = i;
    while i >= 1 {
        let t = lines[i - 1].trim_start();
        if !t.is_empty() && syntax.line.iter().any(|m| t.starts_with(m)) {
            start = i - 1;
            i -= 1;
        } else {
            break;
        }
    }
    (start < line_start - 1).then(|| lines[start..line_start - 1].join("\n").trim().to_string())
}

/// The node properties of a declaration with its `body_prefix` and `doc` added (when the
/// parser did not set them).
pub fn with_embedding_text(props: PropertyMap, source: &str, line_start: usize, line_end: usize, syntax: &CommentSyntax) -> PropertyMap {
    let mut props = props;
    if props.get_string("body_prefix").is_none() {
        if let Some(body) = body_prefix_of_lines(source, line_start, line_end) {
            props = props.with("body_prefix", body);
        }
    }
    if props.get_string("doc").is_none() {
        if let Some(doc) = leading_comment(source, line_start, syntax) {
            props = props.with("doc", doc);
        }
    }
    props
}

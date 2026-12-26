// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Produces a DockerIR with stages, instructions and stage
//   references; adds handling of the escape directive, final continuations, heredocs and BuildKit comment rules before
//   parsing.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AST extraction for Dockerfile source code.

use codegraph_parser_api::{CodeIR, ModuleEntity, ParserConfig, ParserError};
use std::path::Path;
use tree_sitter::Parser;

use crate::visitor::{DockerEntry, DockerfileVisitor};

/// module in `ir`, stages/instructions and stage references beside it.
pub(crate) struct DockerIR {
    pub ir: CodeIR,
    pub entries: Vec<DockerEntry>,
    pub references: Vec<(usize, usize)>,
}

/// Escape token of the leading parser directives (BuildKit rules: lines from the
/// top, leading blanks and BOM ignored, until the first line that is not a valid
/// `# name=value` directive among syntax/escape/check).
fn escape_token(source: &str) -> char {
    let mut escape = '\\';
    for line in source.trim_start_matches('\u{feff}').split('\n') {
        let line = line.trim_end_matches(['\r', '\n']).trim_start_matches([' ', '\t', '\x0b', '\x0c', '\r']);
        let Some(body) = line.strip_prefix('#') else { break };
        let Some((name, value)) = body.split_once('=') else { break };
        let name = name.trim();
        let valid_name = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && name.chars().all(|c| c.is_ascii_alphanumeric());
        let name = name.to_ascii_lowercase();
        if !valid_name || !matches!(name.as_str(), "syntax" | "escape" | "check") {
            break;
        }
        let value = value.trim();
        if value.is_empty() {
            break;
        }
        if name == "escape" && value == "`" {
            escape = '`';
        }
    }
    escape
}

/// Same-length source for the grammar when the escape token is the backtick:
/// `\` becomes the plain `/`, `` ` `` becomes `\`. Node offsets stay valid for
/// the original text.
fn escape_rewrite(source: &str) -> Option<String> {
    (escape_token(source) == '`').then(|| {
        source.chars().map(|c| match c {
            '\\' => '/',
            '`' => '\\',
            c => c,
        }).collect()
    })
}

/// A continuation on the last instruction line followed only by blank or comment
/// lines ends the instruction (BuildKit); the grammar would wait for one more line,
/// so the backslash becomes a blank (same length).
fn drop_final_continuation(text: &mut String) {
    let mut offset = 0;
    let lines: Vec<(usize, &str)> = text
        .split('\n')
        .map(|line| {
            let start = offset;
            offset += line.len() + 1;
            (start, line)
        })
        .collect();
    let at = lines.into_iter().rev().find_map(|(start, line)| {
        let trimmed = line.trim_end_matches([' ', '\t', '\r']);
        let content = trimmed.trim_start_matches([' ', '\t']);
        if content.is_empty() || content.starts_with('#') {
            return None;
        }
        Some((trimmed.ends_with('\\') && !trimmed.ends_with("\\\\")).then(|| start + trimmed.len() - 1))
    });
    if let Some(Some(at)) = at {
        text.replace_range(at..at + 1, " ");
    }
}

/// The heredoc words opened by an instruction line (`<<EOT`, `<<-"EOT"`): (word, leading tabs
/// stripped from the terminator).
fn heredoc_words(line: &str) -> Vec<(String, bool)> {
    let mut words = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("<<") {
        rest = &rest[at + 2..];
        let strip = rest.starts_with('-');
        let body = rest.trim_start_matches('-');
        let unquoted = body.trim_start_matches(['"', '\'']);
        let word: String = unquoted.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if !word.is_empty() {
            words.push((word, strip));
        }
    }
    words
}

/// BuildKit `parser.Parse`: inside a line
/// continuation, comment lines (first non-blank `#`) are skipped, so they become a blank
/// continuation line (blanks ending with `\`, which the grammar takes as a separator); a `#`
/// that does not open a line is plain text, so it becomes `_` for the grammar (whose comment
/// token would take the rest of the line). Heredoc bodies are left as they are. Same length;
/// the visitor reads the original text.
fn buildkit_comments(text: &mut String) {
    let mut out = String::with_capacity(text.len());
    let mut continued = false;
    let mut instruction = String::new();
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if let Some((word, strip)) = heredocs.first() {
            let terminator = if *strip { line.trim_start_matches('\t') } else { line };
            if terminator.trim_end_matches('\r') == word {
                heredocs.remove(0);
            }
            out.push_str(line);
            continue;
        }
        let content = line.trim_start_matches([' ', '\t']);
        if content.starts_with('#') {
            if continued {
                let body = line.trim_end_matches('\r');
                out.push_str(&" ".repeat(body.len() - 1));
                out.push('\\');
                out.push_str(&line[body.len()..]);
            } else {
                out.push_str(line);
            }
            continue;
        }
        if content.trim_end().is_empty() {
            out.push_str(line);
            continue;
        }
        out.push_str(&line.replace('#', "_"));
        if !continued {
            instruction.clear();
        }
        instruction.push_str(line);
        let trimmed = line.trim_end_matches([' ', '\t', '\r']);
        continued = trimmed.ends_with('\\') && !trimmed.ends_with("\\\\");
        if !continued {
            let keyword = instruction.trim_start().split_whitespace().next().unwrap_or("").to_ascii_uppercase();
            if matches!(keyword.as_str(), "RUN" | "COPY" | "ADD") {
                heredocs = heredoc_words(&instruction);
            }
        }
    }
    *text = out;
}

/// Parse a Dockerfile source string into the stage/instruction model.
pub(crate) fn extract(
    source: &str,
    file_path: &Path,
    _config: &ParserConfig,
) -> Result<DockerIR, ParserError> {
    let mut parser = Parser::new();
    let language = crate::ts_dockerfile::language();
    parser
        .set_language(&language)
        .map_err(|e| ParserError::ParseError(file_path.to_path_buf(), e.to_string()))?;

    // with `# escape=`` ` the grammar sees the backtick as `\`.
    // A last line without newline (`RUN a \` at EOF) is complete for BuildKit; the
    // grammar needs the newline. Offsets of the original text are unchanged.
    let mut text = escape_rewrite(source).unwrap_or_else(|| source.to_string());
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    buildkit_comments(&mut text);
    drop_final_continuation(&mut text);
    let tree = parser.parse(&text, None).ok_or_else(|| {
        ParserError::ParseError(file_path.to_path_buf(), "Failed to parse".to_string())
    })?;

    let root_node = tree.root_node();

    let mut ir = CodeIR::new(file_path.to_path_buf());

    let module_name = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Dockerfile")
        .to_string();
    ir.module = Some(ModuleEntity {
        name: module_name,
        path: file_path.display().to_string(),
        language: "dockerfile".to_string(),
        line_count: source.lines().count(),
        doc_comment: None,
        attributes: Vec::new(),
    });

    let mut visitor = DockerfileVisitor::new(source.as_bytes());
    visitor.visit_node(root_node);

    let entries = visitor.entries;
    let references = visitor.references;

    Ok(DockerIR { ir, entries, references })
}

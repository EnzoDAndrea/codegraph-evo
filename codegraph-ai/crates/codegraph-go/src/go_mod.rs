// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// a `go.mod` file is a `CodeFile`
// node with the module path (`module` directive) and the left-hand paths of its `replace` directives, so the
// server's package pass maps import paths of the module to directories of the repository. No other node or edge.
use codegraph::{CodeGraph, NodeType, PropertyMap};
use codegraph_parser_api::{FileInfo, ParserError};
use std::path::Path;
use std::time::Duration;

/// `go.mod` by name (any directory).
pub(crate) fn is_go_mod(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()) == Some("go.mod")
}

/// One path of a directive line: unquoted (`"…"` or `` `…` ``), without a trailing `// comment`.
fn first_path(rest: &str) -> Option<String> {
    let rest = rest.split("//").next().unwrap_or("").trim();
    let token = rest.split_whitespace().next()?;
    let token = token.trim_matches('"').trim_matches('`');
    (!token.is_empty()).then(|| token.to_owned())
}

/// (module path, replaced paths) of a `go.mod` text; the module is None without a `module` directive.
pub(crate) fn read(source: &str) -> (Option<String>, Vec<String>) {
    let mut module = None;
    let mut replaces = Vec::new();
    let mut in_replace_block = false;
    for line in source.lines() {
        let line = line.trim();
        if in_replace_block {
            if line.starts_with(')') {
                in_replace_block = false;
            } else if let Some(path) = first_path(line) {
                replaces.push(path);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("module") {
            if rest.starts_with(char::is_whitespace) || rest.starts_with('"') {
                module = first_path(rest).or(module);
            }
        } else if let Some(rest) = line.strip_prefix("replace") {
            let rest = rest.trim_start();
            if rest.starts_with('(') {
                in_replace_block = true;
            } else if let Some(path) = first_path(rest) {
                replaces.push(path);
            }
        }
    }
    (module, replaces)
}

pub(crate) fn map(source: &str, path: &Path, graph: &mut CodeGraph) -> Result<FileInfo, ParserError> {
    let (module, replaces) = read(source);
    let mut props = PropertyMap::new()
        .with("name", "go.mod")
        .with("path", path.display().to_string())
        .with("language", "go")
        .with("go_mod_replaces", serde_json::to_string(&replaces).unwrap_or_else(|_| "[]".into()));
    if let Some(module) = module {
        props = props.with("go_module", module);
    }
    let file_id = graph.add_node(NodeType::CodeFile, props).map_err(|e| ParserError::GraphError(e.to_string()))?;
    Ok(FileInfo {
        file_path: path.to_path_buf(),
        file_id,
        functions: Vec::new(),
        classes: Vec::new(),
        traits: Vec::new(),
        imports: Vec::new(),
        parse_time: Duration::ZERO,
        line_count: source.lines().count(),
        byte_count: source.len(),
    })
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! honour
//! `linguist-language` overrides from `.gitattributes` files inside the
//! registered workspace roots when choosing a parser.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct LinguistOverrides {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    roots: Vec<PathBuf>,
    rules: HashMap<PathBuf, Arc<Vec<Rule>>>,
}

struct Rule {
    matcher: globset::GlobMatcher,
    /// Pattern without `/`: matched against the basename at any depth.
    basename: bool,
    /// `None`: the attribute is unset (`-linguist-language`).
    language: Option<String>,
}

impl LinguistOverrides {
    /// Replace the workspace roots and drop cached `.gitattributes` rules.
    pub fn set_roots(&self, roots: &[PathBuf]) {
        let mut state = self.state.lock().unwrap();
        state.roots = roots.to_vec();
        state.rules.clear();
    }

    /// Normalised language declared for `path`, if any: rules of every
    /// `.gitattributes` from the root down; later lines and deeper files win.
    pub fn language_for(&self, path: &Path) -> Option<String> {
        let (Some(name), Some(parent)) = (path.file_name(), path.parent()) else { return None };
        let mut state = self.state.lock().unwrap();
        let root = state.roots.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len())?.clone();
        let mut dirs = vec![root.clone()];
        if let Ok(relative) = parent.strip_prefix(&root) {
            for component in relative.components() {
                let next = dirs.last().unwrap().join(component);
                dirs.push(next);
            }
        }
        let mut language = None;
        for dir in dirs {
            let rules = state.rules.entry(dir.clone()).or_insert_with(|| Arc::new(load(&dir))).clone();
            let Ok(relative) = path.strip_prefix(&dir) else { continue };
            for rule in rules.iter() {
                let target = if rule.basename { Path::new(name) } else { relative };
                if rule.matcher.is_match(target) {
                    language = Some(rule.language.clone());
                }
            }
        }
        language.flatten()
    }
}

fn load(dir: &Path) -> Vec<Rule> {
    std::fs::read_to_string(dir.join(".gitattributes")).map(|text| parse(&text)).unwrap_or_default()
}

/// Lines setting or unsetting `linguist-language`; macros, comments, negative
/// and directory-only patterns (which never match files) are skipped.
fn parse(text: &str) -> Vec<Rule> {
    let mut rules = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("[attr]") {
            continue;
        }
        let (pattern, attributes) = split_pattern(line);
        if pattern.is_empty() || pattern.starts_with('!') || pattern.ends_with('/') {
            continue;
        }
        let mut language = None;
        for attribute in attributes.split_whitespace() {
            if let Some(value) = attribute.strip_prefix("linguist-language=") {
                language = Some(Some(normalize(value)));
            } else if matches!(attribute, "-linguist-language" | "!linguist-language" | "linguist-language") {
                language = Some(None);
            }
        }
        let Some(language) = language else { continue };
        let glob = globset::GlobBuilder::new(pattern.trim_start_matches('/'))
            .literal_separator(true)
            .backslash_escape(true)
            .build();
        match glob {
            Ok(glob) => rules.push(Rule { matcher: glob.compile_matcher(), basename: !pattern.contains('/'), language }),
            Err(error) => tracing::warn!("Invalid .gitattributes pattern '{}': {}", pattern, error),
        }
    }
    rules
}

/// Pattern (optionally a C-style quoted string) and the remaining attributes.
fn split_pattern(line: &str) -> (String, &str) {
    if let Some(quoted) = line.strip_prefix('"') {
        let mut pattern = String::new();
        let mut chars = quoted.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return (pattern, &quoted[i + 1..]),
                '\\' => pattern.extend(chars.next().map(|(_, c)| c)),
                c => pattern.push(c),
            }
        }
        return (String::new(), "");
    }
    match line.find(char::is_whitespace) {
        Some(i) => (line[..i].to_string(), &line[i..]),
        None => (line.to_string(), ""),
    }
}

/// Linguist names and aliases mapped to `ParserRegistry::get_parser` names.
fn normalize(value: &str) -> String {
    let value = value.to_ascii_lowercase();
    match value.as_str() {
        "yml" => "yaml",
        "shell" | "sh" | "zsh" | "shellscript" => "bash",
        "js" | "node" => "javascript",
        "ts" | "tsx" => "typescript",
        "cpp" => "c++",
        "cs" => "c#",
        "obj-c" | "objc" => "objective-c",
        "py" | "python3" => "python",
        "rb" => "ruby",
        "rs" => "rust",
        "golang" => "go",
        "fortran-free-form" => "fortran",
        other => other,
    }
    .to_string()
}

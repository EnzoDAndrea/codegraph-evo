// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a lexical index of whole files, for every language
//!. A file is scored for a question like `grep` would read it, BM25 over the stems of its full text,
//! so words anywhere in the file count, not only in the documentation and first bytes of one symbol.
//! the same files ranked exactly as the CLI baseline
//! `git grep -i -w -F` ranks them (distinct question words found, then matching lines, then path).
//! the text is the served generation's verified source snapshot.

use super::coverage::{indexed, stem_counts, stems};
use crate::domain::node_props;
use codegraph::{CodeGraph, NodeId, NodeType};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Largest file read for the index (the text search reads the same).
const MAX_FILE_BYTES: u64 = crate::indexer::MAX_SOURCE_BYTES;
const K1: f32 = 1.2;
const B: f32 = 0.75;

#[derive(Debug)]
struct FileEntry {
    path: String,
    /// node the search filters are checked on (the file node, else the first symbol)
    anchor: NodeId,
    /// symbols declared in the file, in line order
    symbols: Vec<NodeId>,
    length: f32,
    test: bool,
}

/// Inverted index stem -> (file, occurrences).
#[derive(Debug, Default)]
pub struct FileLexIndex {
    files: Vec<FileEntry>,
    postings: HashMap<String, Vec<(u32, u32)>>,
    average_length: f32,
    /// whole word (lower case) -> (file, lines containing it)
    grep_postings: HashMap<String, Vec<(u32, u32)>>,
}

/// where the served source is read from.
pub(crate) struct SourceReader {
    /// snapshot root, workspace root and sha256 per relative path (`sources-manifest.json`)
    snapshot: Option<(PathBuf, String, HashMap<String, String>)>,
}

impl SourceReader {
    /// The reader's environment: `CODEGRAPH_SOURCE_SNAPSHOT_ROOT` (with `sources-manifest.json` next to it) and
    /// `CODEGRAPH_WORKSPACE_ROOT`; without them the node path is read directly.
    pub(crate) fn from_env() -> Self {
        let root = std::env::var("CODEGRAPH_SOURCE_SNAPSHOT_ROOT").ok();
        let workspace = std::env::var("CODEGRAPH_WORKSPACE_ROOT").unwrap_or_default();
        Self::new(root.as_deref().map(Path::new), &workspace)
    }

    pub(crate) fn new(snapshot_root: Option<&Path>, workspace_root: &str) -> Self {
        let snapshot = snapshot_root.and_then(|root| {
            let manifest: HashMap<String, String> = std::fs::read(root.parent()?.join("sources-manifest.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())?;
            Some((root.to_path_buf(), workspace_root.trim_end_matches('/').to_owned(), manifest))
        });
        Self { snapshot }
    }

    /// The file's text (at most 4 MiB, no NUL byte, lossy UTF-8): from the snapshot, sha256 verified, when there is
    /// one; else from the node path.
    pub(crate) fn read(&self, path: &str) -> Option<String> {
        let (file, digest) = match &self.snapshot {
            Some((root, workspace, manifest)) => {
                let relative = path.strip_prefix(workspace.as_str())?.trim_start_matches('/');
                if relative.split('/').any(|c| c.is_empty() || c == "." || c == "..") {
                    return None;
                }
                (root.join(relative), Some(manifest.get(relative)?))
            }
            None => (PathBuf::from(path), None),
        };
        let metadata = std::fs::symlink_metadata(&file).ok()?;
        if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
            return None;
        }
        let bytes = std::fs::read(&file).ok()?;
        if digest.is_some_and(|d| format!("{:x}", Sha256::digest(&bytes)) != *d) || bytes.contains(&0) {
            return None;
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// the stop words of the CLI baseline (`STOPWORDS` of `scripts/b388_semantic_campaign.py`).
const GREP_STOPWORDS: &[&str] = &[
    "a", "an", "the", "of", "to", "in", "on", "for", "and", "or", "by", "with", "from", "into", "that", "this", "these",
    "those", "which", "what", "where", "when", "how", "is", "are", "be", "been", "being", "it", "its", "as", "at", "not",
    "no", "any", "all", "each", "every", "some", "such", "than", "then", "there", "their", "them", "they", "can",
    "could", "should", "would", "will", "may", "might", "must", "do", "does", "did", "done", "has", "have", "had", "i",
    "we", "you", "your", "our", "my", "me", "find", "code", "function", "method", "class", "whose", "who", "given",
    "using", "use", "used", "uses", "without", "within", "over", "under", "about", "between", "per", "via", "one",
    "two", "get", "gets", "il", "lo", "la", "le", "gli", "un", "una", "uno", "di", "da", "con", "su", "tra", "fra",
    "che", "chi", "come", "dove", "quando", "quale", "quali", "del", "della", "dei", "delle", "nel", "nella", "nei",
    "nelle", "al", "alla", "ai", "alle", "dal", "dalla", "e", "o", "non", "se", "si", "ha", "hanno", "è", "sono",
    "viene", "vengono", "codice", "funzione", "metodo", "classe", "trova", "cerca",
];

/// a letter of a question word (`[a-zà-ÿ]` after lower case).
fn question_letter(c: char) -> bool {
    c.is_ascii_lowercase() || ('à'..='ÿ').contains(&c)
}

/// the question words of the CLI baseline: runs of `[a-zà-ÿ]` of the lower-case question, at least 3
/// characters, no stop word, sorted and distinct.
pub(crate) fn grep_words(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    let mut words: Vec<String> = lower
        .split(|c: char| !question_letter(c))
        .filter(|w| w.chars().count() >= 3 && !GREP_STOPWORDS.contains(w))
        .map(str::to_owned)
        .collect();
    words.sort();
    words.dedup();
    words
}

/// the whole words of a line `git grep -i -w -F` can match with a question word: ASCII words (runs of
/// ASCII letters, digits, `_` made of letters only) and runs of question letters holding an accented letter whose
/// neighbours are not ASCII word characters; lower case.
fn grep_line_words(line: &str, out: &mut HashSet<String>) {
    let ascii_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if ascii_word(chars[i]) {
            let start = i;
            while i < chars.len() && ascii_word(chars[i]) {
                i += 1;
            }
            let run = &chars[start..i];
            if run.len() >= 3 && run.iter().all(char::is_ascii_alphabetic) {
                out.insert(run.iter().map(char::to_ascii_lowercase).collect());
            }
        } else {
            i += 1;
        }
    }
    // accented question words: a run of question letters (lower case) with at least one non-ASCII letter
    let mut i = 0;
    while i < chars.len() {
        let lower = chars[i].to_lowercase().next().unwrap_or(chars[i]);
        if question_letter(lower) {
            let start = i;
            let mut run = String::new();
            while i < chars.len() {
                let c = chars[i].to_lowercase().next().unwrap_or(chars[i]);
                if !question_letter(c) {
                    break;
                }
                run.push(c);
                i += 1;
            }
            let bounded = (start == 0 || !ascii_word(chars[start - 1])) && (i == chars.len() || !ascii_word(chars[i]));
            if bounded && !run.is_ascii() && run.chars().count() >= 3 {
                out.insert(run);
            }
        } else {
            i += 1;
        }
    }
}

/// one file of `lexicalFiles`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GrepFile {
    pub file: String,
    pub words: usize,
    pub lines: usize,
}

impl FileLexIndex {
    pub fn build(graph: &CodeGraph) -> Self {
        Self::build_with(graph, &SourceReader::from_env())
    }

    pub(crate) fn build_with(graph: &CodeGraph, reader: &SourceReader) -> Self {
        // every path with a file node or a symbol, so a parser without file nodes is covered too
        let mut by_path: BTreeMap<String, (Option<NodeId>, Vec<(i64, NodeId)>)> = BTreeMap::new();
        for (id, node) in graph.iter_nodes() {
            let path = node_props::path(node);
            if path.is_empty() {
                continue;
            }
            if node.node_type == NodeType::CodeFile {
                by_path.entry(path.to_owned()).or_default().0 = Some(id);
            } else if indexed(node) {
                let line = node.properties.get_int("line_start").unwrap_or(0);
                by_path.entry(path.to_owned()).or_default().1.push((line, id));
            }
        }
        let mut index = Self::default();
        let mut total = 0f64;
        for (path, (file_node, mut symbols)) in by_path {
            symbols.sort();
            let symbols: Vec<NodeId> = symbols.into_iter().map(|(_, id)| id).collect();
            let Some(anchor) = file_node.or_else(|| symbols.first().copied()) else { continue };
            let text = reader.read(&path).unwrap_or_else(|| {
                // unreadable source: the names, documentation and source prefixes of its symbols
                let mut text = String::new();
                for id in &symbols {
                    if let Ok(node) = graph.get_node(*id) {
                        for key in ["name", "doc", "body_prefix"] {
                            if let Some(value) = node.properties.get_string(key) {
                                text.push_str(value);
                                text.push('\n');
                            }
                        }
                    }
                }
                text
            });
            let counts = stem_counts(&text);
            let length: u32 = counts.values().sum();
            if length == 0 {
                continue;
            }
            let file = index.files.len() as u32;
            for (word, count) in counts {
                index.postings.entry(word).or_default().push((file, count));
            }
            let mut lines: HashMap<String, u32> = HashMap::new();
            let mut words = HashSet::new();
            for line in text.lines() {
                words.clear();
                grep_line_words(line, &mut words);
                for word in words.drain() {
                    *lines.entry(word).or_default() += 1;
                }
            }
            for (word, count) in lines {
                index.grep_postings.entry(word).or_default().push((file, count));
            }
            total += f64::from(length);
            index.files.push(FileEntry {
                test: node_props::is_test_path(&path),
                path,
                anchor,
                symbols,
                length: length as f32,
            });
        }
        if !index.files.is_empty() {
            index.average_length = (total / index.files.len() as f64) as f32;
        }
        index
    }

    fn idf(&self, word: &str) -> f32 {
        let n = self.files.len() as f32;
        let df = self.postings.get(word).map_or(0, Vec::len) as f32;
        (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
    }

    /// The files best matching a question, BM25 descending (ties: path), at most `k`. Question words no file
    /// contains add nothing; test files are left out unless `include_tests`; `admits` checks the search filters on
    /// the file's anchor node.
    pub fn rank(&self, query: &str, include_tests: bool, admits: impl Fn(NodeId) -> bool, k: usize) -> Vec<(usize, f32)> {
        let mut scores: HashMap<u32, f32> = HashMap::new();
        for word in stems(query) {
            let Some(postings) = self.postings.get(&word) else { continue };
            let idf = self.idf(&word);
            for &(file, count) in postings {
                let entry = &self.files[file as usize];
                if entry.test && !include_tests {
                    continue;
                }
                let tf = count as f32;
                let norm = K1 * (1.0 - B + B * entry.length / self.average_length.max(1.0));
                *scores.entry(file).or_default() += idf * tf * (K1 + 1.0) / (tf + norm);
            }
        }
        let mut ranked: Vec<(usize, f32)> = scores.into_iter().map(|(f, s)| (f as usize, s)).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| self.files[a.0].path.cmp(&self.files[b.0].path)));
        let mut out = Vec::new();
        for (file, score) in ranked {
            if out.len() == k {
                break;
            }
            if admits(self.files[file].anchor) {
                out.push((file, score));
            }
        }
        out
    }

    /// the question words and the first `k` files as `git grep -i -w -F` ranks them: distinct words
    /// found (descending), lines with a match (descending), path; test files included; `admits` checks the search
    /// filters on the file's anchor node.
    pub fn grep_files(&self, query: &str, admits: impl Fn(NodeId) -> bool, k: usize) -> (Vec<String>, Vec<GrepFile>) {
        let words = grep_words(query);
        let mut hits: HashMap<u32, (usize, usize)> = HashMap::new();
        for word in &words {
            for &(file, lines) in self.grep_postings.get(word).map(Vec::as_slice).unwrap_or_default() {
                let entry = hits.entry(file).or_default();
                entry.0 += 1;
                entry.1 += lines as usize;
            }
        }
        let mut ranked: Vec<(u32, (usize, usize))> = hits.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1 .0.cmp(&a.1 .0).then_with(|| b.1 .1.cmp(&a.1 .1))
                .then_with(|| self.files[a.0 as usize].path.cmp(&self.files[b.0 as usize].path))
        });
        let files = ranked
            .into_iter()
            .filter(|(file, _)| admits(self.files[*file as usize].anchor))
            .take(k)
            .map(|(file, (words, lines))| GrepFile { file: self.files[file as usize].path.clone(), words, lines })
            .collect();
        (words, files)
    }

    pub fn path(&self, file: usize) -> &str {
        &self.files[file].path
    }

    pub fn symbols(&self, file: usize) -> &[NodeId] {
        &self.files[file].symbols
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// positions (1-based, in the non-exact group) that take the next lexical file.
pub(crate) const FUSE_POSITIONS: [usize; 3] = [2, 5, 8];
/// lexical files considered per question.
pub(crate) const FUSE_FILES: usize = 3;

/// at each position of [`FUSE_POSITIONS`] (counted after `exact` results), move up the first result
/// of the next lexical file not already shown above that position. A file without any result is skipped; the exact
/// groups are untouched; the other results keep their relative order.
pub(crate) fn fuse<T>(results: &mut Vec<T>, exact: usize, lexical: &[String], path_of: impl Fn(&T) -> String) {
    let mut next = 0;
    for position in FUSE_POSITIONS {
        let at = exact + position - 1;
        if at >= results.len() {
            break;
        }
        while next < lexical.len() {
            let file = &lexical[next];
            next += 1;
            if results[exact..at].iter().any(|r| &path_of(r) == file) {
                continue;
            }
            if let Some(found) = results[at..].iter().position(|r| &path_of(r) == file) {
                let moved = results.remove(at + found);
                results.insert(at, moved);
                break;
            }
        }
    }
}

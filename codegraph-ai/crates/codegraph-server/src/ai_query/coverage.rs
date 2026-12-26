// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! how much of a descriptive question the
//! documentation (`doc`) and the source (`body_prefix`) of a symbol cover, IDF-weighted, for every language whose
//! parser emits those properties.

use codegraph::{CodeGraph, NodeId, NodeType};
use std::collections::{BTreeSet, HashMap};

/// Words that carry no meaning in a question (English and Italian).
const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "from", "into", "that", "this", "these", "those", "which", "what", "where", "when",
    "how", "are", "was", "were", "been", "being", "its", "not", "any", "all", "each", "every", "some", "such", "than",
    "then", "there", "their", "them", "they", "can", "could", "should", "would", "will", "may", "might", "must",
    "does", "did", "done", "has", "have", "had", "you", "your", "our", "one", "two", "via", "per", "about", "over",
    "under", "between", "without", "within", "given", "using", "use", "used", "uses", "also", "only", "other", "else",
    "otherwise", "like", "e.g", "whether", "tell", "find", "code", "function", "method", "class", "che", "chi",
    "come", "dove", "quando", "quale", "quali", "del", "della", "dei", "delle", "nel", "nella", "nei", "nelle",
    "alla", "alle", "dal", "dalla", "non", "sono", "viene", "vengono", "una", "uno", "per", "con", "tra", "fra",
    "gli", "codice", "funzione", "metodo", "classe", "trova", "cerca", "anche", "solo", "altrimenti", "cioè",
];

/// The node types whose documentation and source count (symbols, not files or external modules).
pub(crate) fn indexed(node: &codegraph::Node) -> bool {
    match node.node_type {
        NodeType::Function | NodeType::Class | NodeType::Interface | NodeType::Type => true,
        NodeType::Module => node.properties.get_string("is_external") != Some("true"),
        _ => false,
    }
}

/// A simple stem: the suffix `ing`, `ed`, `es` or `s` is removed when a stem of at least 4 letters remains, then a
/// final `e` when 4 letters remain (`cache`, `cached` and `caches` share `cach`).
pub(crate) fn stem(word: &str) -> String {
    let mut root = word;
    for suffix in ["ing", "ed", "es", "s"] {
        if let Some(r) = word.strip_suffix(suffix) {
            if r.chars().count() >= 4 && !(suffix == "s" && r.ends_with('s')) {
                root = r;
                break;
            }
        }
    }
    match root.strip_suffix('e') {
        Some(r) if r.chars().count() >= 4 => r.to_owned(),
        _ => root.to_owned(),
    }
}

/// The distinct stems of a text: the BM25 split (separators, snake_case, CamelCase, lower case), words of at least
/// 3 letters, no stop words. Ordered: a sum of weights taken in another order differs in its last
/// digit, and with it the place of two results of nearly equal score.
pub(crate) fn stems(text: &str) -> BTreeSet<String> {
    super::text_index::tokenize(text)
        .into_iter()
        .filter(|t| t.chars().count() >= 3 && !STOPWORDS.contains(&t.as_str()))
        .map(|t| stem(&t))
        .collect()
}

/// how many times each stem occurs in a text (same split, filter and stem as [`stems`]).
pub(crate) fn stem_counts(text: &str) -> HashMap<String, u32> {
    let mut counts: HashMap<String, u32> = HashMap::new();
    for token in super::text_index::tokenize(text) {
        if token.chars().count() >= 3 && !STOPWORDS.contains(&token.as_str()) {
            *counts.entry(stem(&token)).or_default() += 1;
        }
    }
    counts
}

const IN_DOC: u8 = 1;
const IN_BODY: u8 = 2;

/// Inverted index stem -> symbols, with where the stem occurs (documentation, source).
#[derive(Debug, Default)]
pub struct CoverageIndex {
    postings: HashMap<String, Vec<(NodeId, u8)>>,
    symbols: usize,
}

impl CoverageIndex {
    pub fn build(graph: &CodeGraph) -> Self {
        let mut index = Self::default();
        for (id, node) in graph.iter_nodes() {
            if !indexed(node) {
                continue;
            }
            let doc = node.properties.get_string("doc").map(stems).unwrap_or_default();
            let body = node.properties.get_string("body_prefix").map(stems).unwrap_or_default();
            if doc.is_empty() && body.is_empty() {
                continue;
            }
            index.symbols += 1;
            for word in doc.union(&body) {
                let flags = if doc.contains(word) { IN_DOC } else { 0 } | if body.contains(word) { IN_BODY } else { 0 };
                index.postings.entry(word.clone()).or_default().push((id, flags));
            }
        }
        index
    }

    fn idf(&self, word: &str) -> f32 {
        let df = self.postings.get(word).map_or(0, Vec::len) as f32;
        (1.0 + (self.symbols as f32 - df + 0.5) / (df + 0.5)).ln()
    }

    /// For every symbol containing a word of the question: (documentation coverage, source coverage), each the IDF
    /// of the question words present divided by the IDF of all question words.
    pub fn coverage(&self, query: &str) -> HashMap<NodeId, (f32, f32)> {
        let words = stems(query);
        let total: f32 = words.iter().map(|w| self.idf(w)).sum();
        let mut out: HashMap<NodeId, (f32, f32)> = HashMap::new();
        if total <= f32::EPSILON {
            return out;
        }
        for word in &words {
            let Some(postings) = self.postings.get(word) else { continue };
            let weight = self.idf(word) / total;
            for &(id, flags) in postings {
                let entry = out.entry(id).or_default();
                if flags & IN_DOC != 0 {
                    entry.0 += weight;
                }
                if flags & IN_BODY != 0 {
                    entry.1 += weight;
                }
            }
        }
        out
    }
}

/// the coverage that admits a symbol to the candidate pool (the better of documentation and source).
pub(crate) fn admission(doc: f32, body: f32) -> f32 {
    doc.max(body)
}

/// minimum admission coverage.
pub(crate) const ADMISSION_MIN: f32 = 0.4;

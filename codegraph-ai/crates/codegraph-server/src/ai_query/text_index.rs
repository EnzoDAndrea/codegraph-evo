// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds scoped top-k BM25 search, exact-name and word lookups, a
//   name_words tokenizer and a builder that indexes name phrases; extends tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Text Index with BM25 Scoring
//!
//! Provides fast text-based symbol search using an inverted index with BM25 ranking.
//!
//! Performance targets:
//! - Build time: < 5 seconds for 10K symbols
//! - Query time: < 5ms for typical queries
//! - Memory: ~50 bytes per token occurrence

use codegraph::NodeId;
use std::collections::HashMap;

/// BM25 parameter: term frequency saturation
const K1: f32 = 1.2;

/// BM25 parameter: length normalization factor
const B: f32 = 0.75;

/// Weight multipliers for different match types
const WEIGHT_SYMBOL_NAME: f32 = 3.0;
const WEIGHT_DOCSTRING: f32 = 2.0;
const WEIGHT_COMMENT: f32 = 1.0;

/// A posting in the inverted index, representing one occurrence of a term.
#[derive(Debug, Clone)]
pub struct Posting {
    /// The node that contains this term
    pub node_id: NodeId,
    /// Term frequency in this document
    pub term_frequency: f32,
    /// Weight based on field (name=3.0, docstring=2.0, comment=1.0)
    pub weight: f32,
    /// Position in the original text (for phrase queries, future use)
    pub position: usize,
}

/// Result of a text search query with scoring information.
#[derive(Debug, Clone)]
pub struct TextSearchResult {
    /// The matching node
    pub node_id: NodeId,
    /// BM25 score for ranking
    pub score: f32,
    /// Reason this result matched (for explainability)
    pub match_reason: MatchReason,
}

/// Why a result matched the query (for explainability).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchReason {
    /// Matched in symbol name
    SymbolName,
    /// Matched in docstring
    Docstring,
    /// Matched in comment
    Comment,
    /// Matched in multiple fields
    Multiple,
}

/// Text index using BM25 ranking for symbol search.
#[derive(Debug)]
pub struct TextIndex {
    /// Token -> List of postings (node_id, term_frequency, weight)
    inverted_index: HashMap<String, Vec<Posting>>,
    idf: HashMap<String, f32>,
    /// NodeId -> Document length (for BM25 normalization)
    doc_lengths: HashMap<NodeId, f32>,
    /// Average document length across all documents
    avg_document_length: f32,
    /// Total number of indexed documents
    total_docs: usize,
    /// NodeId -> Primary match reason (for explainability)
    node_match_types: HashMap<NodeId, MatchReason>,
    /// exact symbol name -> nodes, the deterministic exact path of symbol search
    names: HashMap<String, Vec<NodeId>>,
    /// words of a symbol name (two or more, see [`name_words`]) joined by a space -> nodes
    name_phrases: HashMap<String, Vec<NodeId>>,
}

impl TextIndex {
    /// Create a new empty text index.
    pub fn new() -> Self {
        Self {
            inverted_index: HashMap::new(),
            idf: HashMap::new(),
            doc_lengths: HashMap::new(),
            avg_document_length: 0.0,
            total_docs: 0,
            node_match_types: HashMap::new(),
            names: HashMap::new(),
            name_phrases: HashMap::new(),
        }
    }

    /// Build an index from a list of documents.
    /// Each document is (node_id, name, docstring, comments).
    pub fn build(documents: &[(NodeId, String, Option<String>, Vec<String>)]) -> Self {
        let mut builder = TextIndexBuilder::new();
        for (node_id, name, docstring, comments) in documents {
            builder.add_document(*node_id, name, docstring.as_deref(), comments);
        }
        builder.build()
    }

    /// Search the index for matching documents.
    /// Returns results sorted by BM25 score (descending).
    pub fn search(&self, query: &str, limit: usize) -> Vec<TextSearchResult> {
        let tokens = tokenize(query);
        if tokens.is_empty() {
            return Vec::new();
        }

        let mut scores: HashMap<NodeId, f32> = HashMap::new();

        for token in &tokens {
            if let Some(postings) = self.inverted_index.get(token) {
                let idf = self.compute_idf(token);

                for posting in postings {
                    let doc_len = self
                        .doc_lengths
                        .get(&posting.node_id)
                        .copied()
                        .unwrap_or(1.0);
                    let tf = posting.term_frequency;

                    // BM25 formula
                    let numerator = tf * (K1 + 1.0);
                    let denominator =
                        tf + K1 * (1.0 - B + B * (doc_len / self.avg_document_length));
                    let score = idf * (numerator / denominator) * posting.weight;

                    *scores.entry(posting.node_id).or_insert(0.0) += score;
                }
            }
        }

        // Collect and sort results
        let mut results: Vec<_> = scores
            .into_iter()
            .map(|(node_id, score)| TextSearchResult {
                node_id,
                score,
                match_reason: self
                    .node_match_types
                    .get(&node_id)
                    .cloned()
                    .unwrap_or(MatchReason::SymbolName),
            })
            .collect();

        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                // equal scores by identifier, not by the order of the table
                .then_with(|| a.node_id.cmp(&b.node_id))
        });
        results.truncate(limit);
        results
    }

    /// Merge sorted posting cursors per document. Scores are never materialized
    /// for every hit; scope is checked before admission into the bounded heap.
    pub(crate) fn search_scoped_top_k<F, K>(
        &self,
        query: &str,
        limit: usize,
        allowed: F,
        key: K,
        deadline: std::time::Instant,
    ) -> Vec<TextSearchResult>
    where
        F: Fn(NodeId) -> bool,
        K: Fn(NodeId) -> String,
    {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        let tokens = tokenize(query);
        let lists: Vec<_> = tokens
            .iter()
            .filter_map(|token| {
                self.inverted_index
                    .get(token)
                    .map(|postings| (postings, self.compute_idf(token)))
            })
            .collect();
        let mut cursors = BinaryHeap::new();
        for (i, (list, _)) in lists.iter().enumerate() {
            if let Some(p) = list.first() {
                cursors.push(Reverse((p.node_id, i, 0usize)));
            }
        }
        let mut heap = BinaryHeap::new();
        let mut scans = 0usize;
        while let Some(Reverse((id, _, _))) = cursors.peek().copied() {
            if scans % 128 == 0 && std::time::Instant::now() >= deadline {
                break;
            }
            let mut score = 0.0;
            while cursors
                .peek()
                .is_some_and(|Reverse((next, _, _))| *next == id)
            {
                let Reverse((_, i, offset)) = cursors.pop().unwrap();
                let (list, idf) = lists[i];
                let posting = &list[offset];
                let len = self.doc_lengths.get(&id).copied().unwrap_or(1.0);
                let tf = posting.term_frequency;
                score += idf
                    * (tf * (K1 + 1.0)
                        / (tf + K1 * (1.0 - B + B * (len / self.avg_document_length))))
                    * posting.weight;
                if let Some(next) = list.get(offset + 1) {
                    cursors.push(Reverse((next.node_id, i, offset + 1)));
                }
                scans += 1;
            }
            if limit == 0 || !allowed(id) {
                continue;
            }
            heap.push(TopHit {
                node_id: id,
                score,
                key: key(id),
            });
            if heap.len() > limit {
                heap.pop();
            }
        }
        let mut hits = heap.into_vec();
        hits.sort_by(|a, b| a.cmp(b));
        hits.into_iter()
            .map(|h| TextSearchResult {
                node_id: h.node_id,
                score: h.score,
                match_reason: self
                    .node_match_types
                    .get(&h.node_id)
                    .cloned()
                    .unwrap_or(MatchReason::SymbolName),
            })
            .collect()
    }

    /// the nodes whose exact (case-sensitive) symbol name is `name`, in node order.
    pub fn nodes_named(&self, name: &str) -> &[NodeId] {
        self.names.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    /// the nodes whose name has exactly these words in this order (`full dispatch request` ->
    /// `full_dispatch_request`, `fullDispatchRequest`, ...), in node order; empty below two words.
    pub fn nodes_named_by_words(&self, words: &[String]) -> &[NodeId] {
        if words.len() < 2 {
            return &[];
        }
        self.name_phrases.get(&words.join(" ")).map(Vec::as_slice).unwrap_or(&[])
    }

    fn compute_idf(&self, term: &str) -> f32 {
        self.idf.get(term).copied().unwrap_or(0.0)
    }

    /// Get the number of indexed documents.
    pub fn document_count(&self) -> usize {
        self.total_docs
    }

    /// Get the number of unique tokens.
    pub fn token_count(&self) -> usize {
        self.inverted_index.len()
    }

    /// Check if a term exists in the index.
    pub fn has_term(&self, term: &str) -> bool {
        self.inverted_index.contains_key(&term.to_lowercase())
    }
}

// Worst candidate is at the heap root: lower score, then larger stable key.
#[derive(Debug)]
struct TopHit {
    node_id: NodeId,
    score: f32,
    key: String,
}
impl PartialEq for TopHit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}
impl Eq for TopHit {}
impl PartialOrd for TopHit {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for TopHit {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.key.cmp(&other.key))
            .then_with(|| self.node_id.cmp(&other.node_id))
    }
}

impl Default for TextIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Builder for constructing a TextIndex incrementally.
#[derive(Debug)]
pub struct TextIndexBuilder {
    inverted_index: HashMap<String, Vec<Posting>>,
    doc_lengths: HashMap<NodeId, f32>,
    node_match_types: HashMap<NodeId, MatchReason>,
    names: HashMap<String, Vec<NodeId>>,
    name_phrases: HashMap<String, Vec<NodeId>>,
    total_length: f32,
    total_docs: usize,
}

impl TextIndexBuilder {
    /// Create a new index builder.
    pub fn new() -> Self {
        Self {
            inverted_index: HashMap::new(),
            doc_lengths: HashMap::new(),
            node_match_types: HashMap::new(),
            names: HashMap::new(),
            name_phrases: HashMap::new(),
            total_length: 0.0,
            total_docs: 0,
        }
    }

    /// Add a document to the index.
    pub fn add_document(
        &mut self,
        node_id: NodeId,
        name: &str,
        docstring: Option<&str>,
        comments: &[String],
    ) {
        let mut doc_length = 0.0;
        let mut has_name_match = false;
        let mut has_docstring_match = false;
        let mut has_comment_match = false;
        if !name.is_empty() {
            self.names.entry(name.to_string()).or_default().push(node_id);
            let words = name_words(name);
            if words.len() >= 2 {
                self.name_phrases.entry(words.join(" ")).or_default().push(node_id);
            }
            // also the phrase of the simple segment of a qualified name
            let simple = name_words(crate::domain::evidence::simple_segment(name));
            if simple.len() >= 2 && simple != words {
                self.name_phrases.entry(simple.join(" ")).or_default().push(node_id);
            }
        }

        // Index symbol name with high weight
        let name_tokens = tokenize(name);
        for (position, token) in name_tokens.iter().enumerate() {
            self.add_posting(node_id, token, WEIGHT_SYMBOL_NAME, position);
            doc_length += 1.0;
            has_name_match = true;
        }

        // Index docstring with medium weight
        if let Some(doc) = docstring {
            let doc_tokens = tokenize(doc);
            for (position, token) in doc_tokens.iter().enumerate() {
                self.add_posting(node_id, token, WEIGHT_DOCSTRING, position);
                doc_length += 1.0;
            }
            if !doc_tokens.is_empty() {
                has_docstring_match = true;
            }
        }

        // Index comments with lower weight
        for comment in comments {
            let comment_tokens = tokenize(comment);
            for (position, token) in comment_tokens.iter().enumerate() {
                self.add_posting(node_id, token, WEIGHT_COMMENT, position);
                doc_length += 1.0;
            }
            if !comment_tokens.is_empty() {
                has_comment_match = true;
            }
        }

        self.doc_lengths.insert(node_id, doc_length);
        self.total_length += doc_length;
        self.total_docs += 1;

        // Determine primary match type
        let match_reason = if has_name_match && (has_docstring_match || has_comment_match) {
            MatchReason::Multiple
        } else if has_docstring_match {
            MatchReason::Docstring
        } else if has_comment_match {
            MatchReason::Comment
        } else {
            MatchReason::SymbolName
        };
        self.node_match_types.insert(node_id, match_reason);
    }

    /// one more exact simple name of a node (`nodes_named`), without postings.
    pub fn add_exact_name(&mut self, node_id: NodeId, name: &str) {
        if !name.is_empty() {
            self.names.entry(name.to_string()).or_default().push(node_id);
        }
    }

    /// Add a posting to the inverted index.
    fn add_posting(&mut self, node_id: NodeId, token: &str, weight: f32, position: usize) {
        let postings = self.inverted_index.entry(token.to_string()).or_default();

        // Check if we already have a posting for this node
        if let Some(existing) = postings.iter_mut().find(|p| p.node_id == node_id) {
            // Update term frequency and use max weight
            existing.term_frequency += 1.0;
            existing.weight = existing.weight.max(weight);
        } else {
            postings.push(Posting {
                node_id,
                term_frequency: 1.0,
                weight,
                position,
            });
        }
    }

    /// Build the final TextIndex.
    pub fn build(mut self) -> TextIndex {
        let avg_document_length = if self.total_docs > 0 {
            self.total_length / self.total_docs as f32
        } else {
            1.0
        };

        for postings in self.inverted_index.values_mut() {
            postings.sort_by_key(|p| p.node_id);
        }
        for nodes in self.names.values_mut().chain(self.name_phrases.values_mut()) {
            nodes.sort_unstable();
            nodes.dedup();
        }
        let idf = self
            .inverted_index
            .iter()
            .map(|(token, postings)| {
                let mut previous = None;
                let mut df = 0usize;
                for p in postings {
                    if previous != Some(p.node_id) {
                        df += 1;
                        previous = Some(p.node_id);
                    }
                }
                (
                    token.clone(),
                    ((self.total_docs as f32 - df as f32 + 0.5) / (df as f32 + 0.5) + 1.0).ln(),
                )
            })
            .collect();
        TextIndex {
            inverted_index: self.inverted_index,
            idf,
            doc_lengths: self.doc_lengths,
            avg_document_length,
            total_docs: self.total_docs,
            node_match_types: self.node_match_types,
            names: self.names,
            name_phrases: self.name_phrases,
        }
    }
}

impl Default for TextIndexBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// the words of an identifier or of a question, lowercased and in order, none dropped:
/// split on non-alphanumerics, before an uppercase letter that follows a lowercase letter or a digit,
/// and before the last capital of an acronym followed by lowercase (`HTMLParser` -> html, parser).
pub(crate) fn name_words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current).to_lowercase());
            }
            continue;
        }
        if ch.is_uppercase() && !current.is_empty() {
            let prev = chars[i - 1];
            let acronym_end = prev.is_uppercase() && chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            if prev.is_lowercase() || prev.is_numeric() || acronym_end {
                words.push(std::mem::take(&mut current).to_lowercase());
            }
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current.to_lowercase());
    }
    words
}

/// Tokenize a string into lowercase tokens.
/// Splits on non-alphanumeric characters and handles camelCase/snake_case.
/// Handles acronyms like "VALIDATE" or "HTMLParser" correctly.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_was_upper = false;

    for ch in text.chars() {
        if ch.is_alphanumeric() {
            // Handle camelCase: split before uppercase letters
            // BUT: don't split if previous char was also uppercase (handles acronyms like "HTML")
            // AND: don't split if we're at the start of a token
            if ch.is_uppercase() && !current.is_empty() && !prev_was_upper {
                tokens.push(current.to_lowercase());
                current = String::new();
            }
            current.push(ch);
            prev_was_upper = ch.is_uppercase();
        } else {
            // Split on non-alphanumeric
            if !current.is_empty() {
                tokens.push(current.to_lowercase());
                current = String::new();
            }
            prev_was_upper = false;
        }
    }

    if !current.is_empty() {
        tokens.push(current.to_lowercase());
    }

    // Filter out very short tokens (less than 2 chars) except for common programming terms
    tokens
        .into_iter()
        .filter(|t| t.len() >= 2 || matches!(t.as_str(), "id" | "io" | "ok"))
        .collect()
}

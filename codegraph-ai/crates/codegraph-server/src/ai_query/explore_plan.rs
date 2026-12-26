// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! / D3: bounded, versioned IT/EN lexical planning.
use super::*;

pub(super) struct QueryPlan {
    pub lexical_query: String,
    anchors: Vec<String>,
    /// contiguous 2..=6 word sequences in their identifier
    /// spellings (`a_b`, `a-b`, `ab`) with the number of words they cover; with
    /// each word may also be its English translation.
    phrases: HashMap<String, usize>,
    /// The words the phrases are made of: a name with none of them covers no phrase of tokens.
    phrase_words: std::collections::HashSet<String>,
    expansions: Vec<String>,
}
/// Words that carry no content: left out of the lexical query and not counted in the weight of
/// a phrase.
const STOPWORDS: [&str; 18] = [
    "the", "a", "of", "and", "which", "what", "are", "is", "i", "il", "lo", "la", "le", "gli", "di", "e",
    "quali", "sono",
];

/// The content tokens of an identifier (`add_delayed_check_forward`, `startOwnerMonitor`,
/// `Env.find_value`): split at punctuation and at lower-to-upper case changes.
fn identifier_tokens(name: &str) -> usize {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            previous_lower = false;
            tokens.push(std::mem::take(&mut current));
            continue;
        }
        if c.is_uppercase() && previous_lower {
            tokens.push(std::mem::take(&mut current));
        }
        previous_lower = c.is_lowercase() || c.is_ascii_digit();
        current.extend(c.to_lowercase());
    }
    tokens.push(current);
    tokens.iter().filter(|t| !t.is_empty() && !STOPWORDS.contains(&t.as_str())).count()
}

impl QueryPlan {
    pub fn new(original: &str) -> Self {
        let anchors: Vec<_> = original
            .split_whitespace()
            .map(|word| {
                word.trim_matches(|c: char| !c.is_alphanumeric() && !"_:/.-".contains(c))
                    .to_lowercase()
            })
            .filter(|s| !s.is_empty())
            .collect();
        let mut expansions = Vec::new();
        for word in &anchors {
            let translated = match word.as_str() {
                "moduli" | "modulo" => Some("module"),
                "chiamanti" => Some("callers"),
                "dipendenze" => Some("dependencies"),
                "instradamento" => Some("routing"),
                "trasporto" => Some("transport"),
                _ => None,
            };
            for term in translated.into_iter().chain(super::glossary::translations(word).iter().copied()) {
                if expansions.len() < 16 && !expansions.iter().any(|e| e == term) {
                    expansions.push(term.to_owned());
                }
            }
        }
        let lexical_query = anchors
            .iter()
            .filter(|word| !STOPWORDS.contains(&word.as_str()))
            .chain(expansions.iter())
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        // Each position: the word itself and its glossary translations.
        let positions: Vec<Vec<&str>> = anchors
            .iter()
            .filter(|w| w.chars().all(char::is_alphanumeric))
            .map(|w| std::iter::once(w.as_str()).chain(super::glossary::translations(w).iter().copied()).collect())
            .collect();
        let mut phrases = HashMap::new();
        let phrase_words = positions.iter().flatten()
            .flat_map(|word| word.split(|c: char| !c.is_alphanumeric()))
            .map(str::to_owned)
            .collect();
        for n in 2..=positions.len().min(6) {
            for window in positions.windows(n) {
                // a phrase weighs its content words; fewer than two is no phrase
                let content = window.iter().filter(|alternatives| !STOPWORDS.contains(&alternatives[0])).count();
                if content < 2 {
                    continue;
                }
                let mut sequences: Vec<Vec<&str>> = vec![Vec::new()];
                for alternatives in window {
                    sequences = sequences
                        .iter()
                        .flat_map(|prefix| alternatives.iter().map(move |w| [prefix.as_slice(), &[*w]].concat()))
                        .collect();
                }
                for sequence in sequences {
                    for separator in ["_", "-", ""] {
                        let phrase = sequence.join(separator);
                        let weight = phrases.entry(phrase).or_insert(content);
                        *weight = (*weight).max(content);
                    }
                }
            }
        }
        let mut anchors = anchors;
        for word in anchors.clone() {
            for term in super::glossary::translations(&word) {
                if !anchors.iter().any(|a| a == term) {
                    anchors.push((*term).to_owned());
                }
            }
        }
        Self {
            lexical_query,
            anchors,
            phrases,
            phrase_words,
            expansions,
        }
    }
    pub fn description(&self) -> Value {
        json!({"version":2,"method":"technical_tokens_it_en_v2","expansions":self.expansions})
    }

    /// Words of the query a lower-case symbol name covers as a phrase of two or more, 0 for none.
    fn phrase_weight(&self, lower: &str) -> usize {
        self.phrases.get(lower).copied().unwrap_or(0).max(self.token_phrase_weight(lower))
    }


    /// a name with punctuation (`abbr[title]`,
    /// `9300-DELETE-RECORD`) as its lower-case alphanumeric tokens; the longest query
    /// phrase of 2+ words found contiguous among them, 0 if none.
    fn token_phrase_weight(&self, name: &str) -> usize {
        // (a phrase is made of these words only; most names have none of them)
        if self.phrases.is_empty() || !name.split(|c: char| !c.is_alphanumeric()).any(|t| self.phrase_words.contains(t) || t.bytes().any(|b| !b.is_ascii() || b.is_ascii_uppercase())) {
            return 0;
        }
        let tokens: Vec<String> = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase)
            .collect();
        // the weight of the heaviest query phrase found contiguous among the tokens
        (2..=tokens.len().min(6))
            .flat_map(|n| tokens.windows(n).filter_map(|window| self.phrases.get(&window.join("-")).copied()))
            .max()
            .unwrap_or(0)
    }

    /// Words of the query a path component covers (phrase or single word longer than 2).
    fn path_weight(&self, part: &str) -> usize {
        let phrase = self.phrases.get(part).copied().unwrap_or(0);
        let single = usize::from(self.anchors.iter().any(|a| a.len() > 2 && a == part));
        phrase.max(single)
    }
}

/// an identifier written whole weighs its words, as if written separately.
fn whole_weight(name: &str) -> usize {
    identifier_tokens(name).max(1)
}

/// the symbols by lower-case name and by lower-case qualified name, computed once per generation: a question
/// compares its words with the distinct names, not with every symbol.
#[derive(Default)]
pub(super) struct Names {
    by_name: HashMap<Box<str>, Vec<NodeId>>,
    by_qualified: HashMap<Box<str>, Vec<NodeId>>,
}

impl Names {
    pub(super) fn build(symbols: &Symbols) -> Self {
        let mut out = Self::default();
        for (id, (symbol, _, qualified)) in symbols {
            out.by_name.entry(symbol.name.to_lowercase().into()).or_default().push(*id);
            // (a name that is its own qualified name is found by name)
            if *qualified != symbol.name {
                out.by_qualified.entry(qualified.to_lowercase().into()).or_default().push(*id);
            }
        }
        for ids in out.by_name.values_mut().chain(out.by_qualified.values_mut()) {
            ids.shrink_to_fit();
        }
        out
    }

    /// The symbols whose name or qualified name is `word` (lower case), each once.
    fn exactly(&self, word: &str) -> Vec<NodeId> {
        let mut ids: Vec<NodeId> = [&self.by_name, &self.by_qualified].into_iter().filter_map(|table| table.get(word)).flatten().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

type Symbols = HashMap<NodeId, (SymbolInfo, String, String)>;

/// how
/// specific the anchors a symbol matches are — the sum of 1/df over the query anchors equal to
/// its name or qualified name, df the number of symbols with that name.
fn anchor_rarity(plan: &QueryPlan, names: &Names) -> HashMap<NodeId, f64> {
    let mut rarity: HashMap<NodeId, f64> = HashMap::new();
    for anchor in &plan.anchors {
        let ids = names.exactly(anchor);
        for id in &ids {
            *rarity.entry(*id).or_default() += 1.0 / ids.len() as f64;
        }
    }
    rarity
}

// Distinct documentation terms, independent of the source language. Only
// descriptive queries qualify. Repetition and very long comments earn no bonus.
pub(super) fn documentation_anchors(
    plan: &QueryPlan,
    symbols: &Symbols,
    limit: usize,
) -> Vec<(NodeId, usize)> {
    let mut terms: Vec<_> = plan.anchors.iter().map(String::as_str)
        .filter(|t| t.len() >= 3 && !STOPWORDS.contains(t)
            && !matches!(*t, "where" | "how" | "when" | "with" | "from" | "for" | "the" | "dove" | "come" | "per" | "con"))
        .take(32).collect();
    terms.sort_unstable();
    terms.dedup();
    if terms.len() < 4 { return Vec::new(); }
    let mut hits = Vec::new();
    // (most words of a comment have the length or the first letter of no term: they are not rewritten in lower case)
    let first = |word: &str| word.as_bytes()[0].to_ascii_lowercase();
    let possible: std::collections::HashSet<(usize, u8)> = terms.iter().map(|t| (t.len(), first(t))).collect();
    let mut lengths = [false; 256];
    for term in &terms {
        lengths[term.len().min(255)] = true;
    }
    for (&id, (symbol, _, _)) in symbols {
        let Some(doc) = &symbol.docstring else { continue };
        let mut mask = 0u32;
        for word in doc.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3).take(100) {
            if word.is_ascii() && !(lengths[word.len().min(255)] && possible.contains(&(word.len(), first(word)))) {
                continue;
            }
            if let Ok(i) = terms.binary_search(&word.to_lowercase().as_str()) {
                mask |= 1 << i;
            }
        }
        let count = mask.count_ones() as usize;
        if count >= 4 && count * 3 >= terms.len() {
            hits.push((id, count));
        }
    }
    hits.sort_by(|(a, x), (b, y)| y.cmp(x)
        .then_with(|| symbols[a].1.cmp(&symbols[b].1))
        .then_with(|| symbols[a].2.cmp(&symbols[b].2)).then_with(|| a.cmp(b)));
    hits.truncate(limit);
    hits
}

pub(super) fn exact_anchors(
    plan: &QueryPlan,
    symbols: &Symbols,
    names: &Names,
    limit: usize,
) -> Vec<(NodeId, usize, f64)> {
    let mut weights: HashMap<NodeId, usize> = HashMap::new();
    for (name, ids) in &names.by_name {
        let weight = plan.phrase_weight(name);
        if weight > 0 {
            weights.extend(ids.iter().map(|id| (*id, weight)));
        }
    }
    for id in plan.anchors.iter().flat_map(|anchor| names.exactly(anchor)) {
        let whole = whole_weight(&symbols[&id].0.name);
        let weight = weights.entry(id).or_default();
        *weight = (*weight).max(whole);
    }
    let mut ids: Vec<(NodeId, usize)> = weights.into_iter().collect();
    let rarity = anchor_rarity(plan, names);
    let rare = |id: &NodeId| rarity.get(id).copied().unwrap_or(0.0);
    ids.sort_by(|(a, wa), (b, wb)| {
        wb.cmp(wa)
            .then_with(|| rare(b).total_cmp(&rare(a)))
            .then_with(|| symbols[a].1.cmp(&symbols[b].1))
            .then_with(|| symbols[a].2.cmp(&symbols[b].2))
            .then_with(|| a.cmp(b))
    });
    ids.truncate(limit);
    // the rarity also orders the fused ranking at equal weight
    ids.into_iter().map(|(id, weight)| (id, weight, rare(&id))).collect()
}

pub(super) fn graph_anchors(
    plan: &QueryPlan,
    symbols: &Symbols,
    names: &Names,
    limit: usize,
) -> Vec<NodeId> {
    // Single words as before (4 on the name, 1 per path component), plus
    // phrases weighted by the words they cover.
    // an identifier written whole weighs its
    // content tokens, as in `exact_anchors`.
    let named: Vec<std::collections::HashSet<NodeId>> = plan.anchors.iter().map(|anchor| names.exactly(anchor).into_iter().collect()).collect();
    let phrases: HashMap<NodeId, usize> = names.by_name.iter()
        .map(|(name, ids)| (plan.phrase_weight(name), ids))
        .filter(|(weight, _)| *weight > 0)
        .flat_map(|(weight, ids)| ids.iter().map(move |id| (*id, weight)))
        .collect();
    // of a path: which anchors are one of its components, and the weight of its best phrase (one computation per file)
    let mut paths: HashMap<&str, (Vec<bool>, usize)> = HashMap::new();
    let mut found: Vec<_> = symbols
        .iter()
        .filter_map(|(id, (symbol, path, _))| {
            let (components, phrase_path) = paths.entry(path.as_str()).or_insert_with(|| {
                let lower = path.to_lowercase();
                let parts: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
                let weight = parts.iter().map(|part| plan.path_weight(part)).filter(|w| *w > 1).max().unwrap_or(0);
                (plan.anchors.iter().map(|a| a.len() > 2 && parts.contains(&a.as_str())).collect(), weight)
            });
            let single: usize = named.iter().zip(components.iter())
                .map(|(ids, component)| if ids.contains(id) { 4 * whole_weight(&symbol.name) } else { usize::from(*component) })
                .sum();
            let score = single + 4 * phrases.get(id).copied().unwrap_or(0) + *phrase_path;
            (score > 0).then_some((*id, score))
        })
        .collect();
    let rarity = anchor_rarity(plan, names);
    let rare = |id: &NodeId| rarity.get(id).copied().unwrap_or(0.0);
    found.sort_by(|(a, sa), (b, sb)| {
        sb.cmp(sa)
            .then_with(|| rare(b).total_cmp(&rare(a)))
            .then_with(|| symbols[a].1.cmp(&symbols[b].1))
            .then_with(|| symbols[a].2.cmp(&symbols[b].2))
            .then_with(|| a.cmp(b))
    });
    found.into_iter().take(limit).map(|(id, _)| id).collect()
}

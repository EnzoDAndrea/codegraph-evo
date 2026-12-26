// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// Added by CodeGraph Manager, 2026-10-24:.
// SPDX-License-Identifier: Apache-2.0

//! Shared evidence contract of the impact and search tools.
//!
//! - R5 provenance: which repository, served generation, source revision, freshness, engine and
//!   resolver evidence produced an answer, and the limits that bounded it. `aligned` freshness is
//!   snapshot alignment only, never semantic completeness of the graph.
//! - R4 recoverability: whether an omission can be recovered by raising a request limit
//!   (and which one) or not at all (unresolved calls, legacy evidence, resolver limits).
//! - R7 search perimeter: what symbol and pattern search cover and what they never cover.

use serde_json::{json, Value};

/// Version of the impact/search evidence fields (capability `codegraphImpactEvidence`).
pub(crate) const IMPACT_EVIDENCE_VERSION: u64 = 1;
/// Resolver evidence format written by this engine for new generations.
pub(crate) const ENGINE_RESOLVER_EVIDENCE_VERSION: u64 = 1;

/// R8, published in tool descriptions: the recommended agent flow.
pub(crate) const RECOMMENDED_FLOW: &str = "Recommended flow: (1) check repositoryId, servedGeneration, \
sourceCommit (pass expectedRevision to compare it with your revision) and freshness in evidenceProvenance (freshness aligned means the served snapshot equals the \
latest observed checkout, not that the graph is complete); (2) locate the component with codegraph_explore \
mode area, then use mode symbol with an exact target; (3) read proven edges, candidates and omissions with \
their recoverability; (4) when the result is partial with unresolved or legacy evidence, or the change is a \
refactoring, complement with local text search, AST or a language server; (5) validate with tests that match \
the change.";

/// Build identity of this engine binary.
pub(crate) fn engine() -> Value {
    let upstream = crate::metadata::SOURCE_REVISION;
    json!({
        "version": crate::metadata::VERSION,
        "build": crate::metadata::GIT_HASH_SHORT,
        "upstream": upstream.get(..12).unwrap_or(upstream),
    })
}

/// the optional `expectedRevision` argument, a full Git revision (40 or 64
/// hexadecimal characters, normalized to lower case); anything else is an invalid argument.
pub(crate) fn expected_revision(args: &Value) -> Result<Option<String>, &'static str> {
    match args.get("expectedRevision") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text))
            if matches!(text.len(), 40 | 64) && text.chars().all(|c| c.is_ascii_hexdigit()) =>
        {
            Ok(Some(text.to_ascii_lowercase()))
        }
        _ => Err("INDEX_ARGUMENT_INVALID"),
    }
}

/// distinct commits of the snapshots the router serves, in order.
fn served_commits(routed: &Value) -> Vec<String> {
    let mut commits: Vec<String> = Vec::new();
    for snapshot in routed["servedSnapshots"].as_array().into_iter().flatten() {
        if let Some(commit) = snapshot["commitSha"].as_str().filter(|c| !c.is_empty()) {
            let commit = commit.to_ascii_lowercase();
            if !commits.contains(&commit) {
                commits.push(commit);
            }
        }
    }
    commits
}

/// the served source commit when there is exactly one, else null.
pub(crate) fn source_commit(routed: &Value) -> Value {
    match served_commits(routed).as_slice() {
        [single] => json!(single),
        _ => Value::Null,
    }
}

/// comparison of the client's expected revision with the served snapshot
/// commit; `unknown` when the snapshot does not state one or serves several. Never a statement
/// about the client's checkout.
pub(crate) fn revision_comparison(expected: &str, routed: &Value) -> Value {
    let commits = served_commits(routed);
    let (observed, result) = match commits.as_slice() {
        [] => (Value::Null, "unknown"),
        [single] => (json!(single), if single == expected { "match" } else { "mismatch" }),
        _ => (json!(commits), "unknown"),
    };
    json!({"expected": expected, "observed": observed, "result": result,
        "basis": "served_snapshot_commit", "localCheckoutObserved": false})
}

/// Explore variant of the R5 block: repositoryId, servedGeneration, servedTargetRevision,
/// freshness and resolverEvidenceVersion already travel in the response `provenance` (router)
/// and maxBytes/maxDepth/maxNodes in `budget`; only what is missing is added, so the envelope
/// still fits the core at maxBytes 4096.
pub(crate) fn explore_provenance(limits: Value, routed: &Value, expected: Option<&str>) -> Value {
    let mut value = json!({"version": IMPACT_EVIDENCE_VERSION, "engine": engine(), "freshnessScope": "snapshot_alignment_only",
        "sourceCommit": source_commit(routed), "limits": limits});
    if let Some(expected) = expected {
        value["revisionComparison"] = revision_comparison(expected, routed);
    }
    value
}

/// R5 provenance block. `routed` is the provenance object the repository reader injects
/// (scripts/query_reader.py); without it (local stdio engine) generation, revision and freshness
/// are unknown and declared as such, never invented.
pub(crate) fn provenance(routed: &Value, limits: Value) -> Value {
    let from_router = routed.is_object();
    let field = |key: &str| routed.get(key).cloned().unwrap_or(Value::Null);
    let repository = routed
        .get("repositoryId")
        .filter(|v| v.is_string())
        .cloned()
        .or_else(|| {
            std::env::var("CODEGRAPH_REPOSITORY_ID")
                .ok()
                .filter(|v| !v.is_empty())
                .map(Value::from)
        })
        .unwrap_or(Value::Null);
    let freshness = routed
        .get("freshness")
        .filter(|v| v.is_string())
        .cloned()
        .unwrap_or_else(|| json!("unknown"));
    let served_evidence = routed
        .get("resolverEvidenceVersion")
        .filter(|v| v.is_u64())
        .cloned()
        .unwrap_or(Value::Null);
    let mut value = json!({
        "version": IMPACT_EVIDENCE_VERSION,
        "source": if from_router { "router" } else { "engine_local" },
        "repositoryId": repository,
        "servedGeneration": field("servedGeneration"),
        "sourceRevision": field("servedTargetRevision"),
        "sourceRevisionMeaning": "router_target_revision",
        "targetRevision": field("servedTargetRevision"),
        "sourceCommit": source_commit(routed),
        "freshness": freshness,
        "freshnessScope": "snapshot_alignment_only",
        "engine": engine(),
        "resolverEvidenceVersion": {"served": served_evidence, "engine": ENGINE_RESOLVER_EVIDENCE_VERSION},
        "limits": limits,
    });
    let commits = served_commits(routed);
    if commits.len() > 1 {
        value["sourceCommits"] = json!(commits);
    }
    value
}

/// R4: the request limit that recovers an omission, or `false` when more limits (bytes
/// included) cannot recover it. `limits` are the effective limits of the request; a limit already
/// at its maximum is not a recovery.
pub(crate) fn recovery(reason: &str, limits: &Value) -> Value {
    let below = |key: &str, maximum: u64| limits.get(key).and_then(Value::as_u64).is_none_or(|v| v < maximum);
    let (key, maximum) = match reason {
        "budget" => ("maxBytes", 131072),
        "node_limit" | "impact_node_limit" => ("maxNodes", 400),
        "candidate_limit" | "impact_candidate_limit" => ("maxCandidates", 100),
        "file_limit" => ("maxFiles", 20),
        "depth" | "impact_depth" => ("maxDepth", 4),
        "timeout" => ("timeoutMs", 10000),
        _ => return json!(false),
    };
    if below(key, maximum) {
        json!(format!("limits.{key}"))
    } else {
        json!(false)
    }
}

/// Longest recovery value, used by budget reserves that must be pessimistic.

/// R7: perimeter of `codegraph_symbol_search`.
pub(crate) fn symbol_search_scope(semantic: bool) -> Value {
    json!({
        "kind": "symbol_index",
        "lexicalFields": ["name", "docstring", "comments"],
        "semantic": semantic,
        "matchKinds": ["exact_name", "exact_qualified_name", "exact_name_words", "lexical", "semantic"],
        "totalMatches": "candidate_pool_before_type_visibility_filters_and_limit",
        "exactLookup": "simple_and_qualified_names_before_fuzzy_cut",
        "rankingVersion": SYMBOL_RANKING_VERSION,
        "fullText": false,
        "notCovered": ["file_contents_outside_symbols", "string_literals", "unindexed_files"],
        // the second list of a descriptive question
        "lexicalFiles": {
            "rule": "git grep -i -w -F per question word (letters, at least 3, stop words removed); files by distinct words found, then lines with a match, then path",
            "corpus": "code files of every indexed language, served source snapshot (sha256 verified), test files included",
            "limit": 10,
            "when": "questions of at least four plain words (identifiers allowed)",
        },
    })
}

/// R7: perimeter of `codegraph_search_by_pattern`.
pub(crate) fn pattern_search_coverage(body_chars: usize) -> Value {
    json!({
        "kind": "regex_over_symbol_properties",
        "fields": ["name", "signature", "body_prefix", "docstring"],
        "bodyPrefixChars": body_chars,
        "excludedNodeTypes": ["CodeFile", "Module"],
        "fullText": false,
        "notCovered": [
            "module_level_code_and_literals_outside_symbols",
            "function_body_beyond_body_prefix",
            "comments_not_attached_to_symbols",
            "unindexed_files"
        ],
        "exhaustiveTextSearch": "use local text search on the checkout at evidenceProvenance.sourceCommit",
    })
}

/// R7: per-result match kind of symbol search. Exact means the query equals the simple or the
/// qualified name; a question of words equal to the words of the name is `exact_name_words`;
/// anything else is lexical (BM25 tokens) or semantic (vectors only).
pub(crate) fn match_kind(query: &str, name: &str, qualified: Option<&str>, reason: &str) -> &'static str {
    let query = query.trim();
    if !query.is_empty() && (name == query || name_last_segment(name, qualified) == Some(query)) {
        "exact_name"
    } else if qualified.is_some_and(|q| qualified_matches(query, q)) {
        "exact_qualified_name"
    } else if query_words(query).is_some_and(|words| {
        crate::ai_query::name_words(name) == words || crate::ai_query::name_words(simple_segment(name)) == words
    }) {
        "exact_name_words"
    } else if reason == "Semantic" {
        "semantic"
    } else {
        "lexical"
    }
}

/// the simple segment of a name qualified in the name itself (C++ `ns::f`, `Owner.m`):
/// the last segment after `::`, then after `.`; an empty segment leaves the name whole.
pub(crate) fn simple_segment(name: &str) -> &str {
    let last = name.rsplit("::").next().filter(|s| !s.is_empty()).unwrap_or(name);
    last.rsplit('.').next().filter(|s| !s.is_empty()).unwrap_or(last)
}

/// the last `.` segment of a dotted symbol name (Dart named constructor
/// `SourceProvider._` -> `_`) is also an exact simple name, when the node has no different qualified name
/// (a different one already says how the name is qualified). also the last `::` segment of
/// a nested function (`outer::inner`, TS/JS `callback@3:7::f` -> `f`), whichever separator comes last.
pub(crate) fn name_last_segment<'n>(name: &'n str, qualified: Option<&str>) -> Option<&'n str> {
    if qualified.is_some_and(|q| q != name) {
        return None;
    }
    let dot = name.rfind('.').map(|i| (i, i + 1));
    let colons = name.rfind("::").map(|i| (i, i + 2));
    let (owner_end, last_start) = match (dot, colons) {
        (Some(d), Some(c)) => if d.0 > c.0 { d } else { c },
        (Some(d), None) => d,
        (None, Some(c)) => c,
        (None, None) => return None,
    };
    let last = &name[last_start..];
    (owner_end > 0 && !last.is_empty()).then_some(last)
}

/// version of the grouped ordering of symbol search;
/// within a group, declarations before file nodes.
pub(crate) const SYMBOL_RANKING_VERSION: &str = "b393-lexical-files-v1";

/// Groups below this one are exact (`exactTotal`).
pub(crate) const FUZZY_GROUP: u8 = 3;

/// ranking group of a match kind; exact qualified first, then exact simple name,
/// then the name spelled as words, then lexical/semantic results by relevance.
pub(crate) fn match_group(kind: &str) -> u8 {
    match kind {
        "exact_qualified_name" => 0,
        "exact_name" => 1,
        "exact_name_words" => 2,
        _ => FUZZY_GROUP,
    }
}

/// the words of a question (`full dispatch request`) when it has a space and two or more
/// words; a single word or an identifier is not a phrase and keeps the behaviour.
pub(crate) fn query_words(query: &str) -> Option<Vec<String>> {
    let query = query.trim();
    if !query.contains(char::is_whitespace) {
        return None;
    }
    let words = crate::ai_query::name_words(query);
    (words.len() >= 2).then_some(words)
}

/// a question in words describing behaviour (at least four plain words, at most one identifier), whose
/// non-exact results are ordered by semantic similarity. A token is an identifier when it has `_`, `::`, `(`, `/`, a dot
/// between letters or a capital right after a lower-case letter; a plain word has only letters, apostrophes, hyphens.
pub(crate) fn is_descriptive(query: &str) -> bool {
    let (words, identifiers) = question_tokens(query);
    words >= 4 && identifiers <= 1
}

/// a question in words (at least four plain words, any number of identifiers): the grep-equivalent
/// files are listed for it.
pub(crate) fn is_worded_question(query: &str) -> bool {
    question_tokens(query).0 >= 4
}

/// (plain words, identifiers) of a query.
fn question_tokens(query: &str) -> (usize, usize) {
    let (mut words, mut identifiers) = (0usize, 0usize);
    for raw in query.split_whitespace() {
        let token = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '(' && c != ')');
        if token.is_empty() {
            continue;
        }
        let chars: Vec<char> = token.chars().collect();
        let camel = chars.windows(2).any(|w| w[0].is_lowercase() && w[1].is_uppercase());
        let dotted = chars.windows(3).any(|w| w[0].is_alphabetic() && w[1] == '.' && w[2].is_alphabetic());
        if token.contains(['_', '(', '/']) || token.contains("::") || dotted || camel {
            identifiers += 1;
        } else if chars.iter().all(|c| c.is_alphabetic() || *c == '\'' || *c == '-') {
            words += 1;
        }
    }
    (words, identifiers)
}

/// the question asks about tests, so test code keeps its place by score.
pub(crate) fn mentions_tests(query: &str) -> bool {
    query.split(|c: char| !c.is_alphanumeric()).any(|w| w.eq_ignore_ascii_case("test") || w.eq_ignore_ascii_case("tests"))
}

/// hybrid score of a non-exact candidate for a descriptive question: cosine normalised
/// min-max over the candidate pool (clamped), BM25 normalised to its maximum, and the IDF-weighted coverage of
/// the question by the documentation and by the source of the symbol.
pub(crate) fn descriptive_score(bm25_norm: f32, cosine: f32, low: f32, high: f32, doc: f32, body: f32) -> f32 {
    let semantic = if high - low > f32::EPSILON { ((cosine - low) / (high - low)).clamp(0.0, 1.0) } else { 0.0 };
    DESCRIPTIVE_WEIGHTS[0] * semantic + DESCRIPTIVE_WEIGHTS[1] * bm25_norm + DESCRIPTIVE_WEIGHTS[2] * doc.min(1.0)
        + DESCRIPTIVE_WEIGHTS[3] * body.min(1.0)
}

/// weights of cosine, BM25, documentation coverage and source coverage.
pub(crate) const DESCRIPTIVE_WEIGHTS: [f32; 4] = [0.60, 0.10, 0.20, 0.10];

/// `::` and `.` are the same qualifier separator.
pub(crate) fn normalize_qualified(name: &str) -> String {
    name.trim().replace("::", ".")
}

/// a qualified query (it has a separator) matches a qualified name equal to it or
/// ending with it at a segment boundary; `Store.f` never matches `GenerationStore.f`.
pub(crate) fn qualified_matches(query: &str, qualified: &str) -> bool {
    let query = normalize_qualified(query);
    let qualified = normalize_qualified(qualified);
    if query.is_empty() || !query.contains('.') || query.starts_with('.') || query.ends_with('.') {
        return query == qualified && !query.is_empty();
    }
    qualified == query
        || qualified
            .strip_suffix(query.as_str())
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// simple name a qualified query must have (its last segment).
pub(crate) fn query_simple_name(query: &str) -> Option<String> {
    let query = normalize_qualified(query);
    let last = query.rsplit('.').next()?;
    (!last.is_empty() && query.contains('.')).then(|| last.to_string())
}

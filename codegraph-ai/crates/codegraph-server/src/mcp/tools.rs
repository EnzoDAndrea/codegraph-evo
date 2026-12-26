// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds tool definitions and descriptions for the new index status
//   and index operation tools, filters, English-query guidance and evidence provenance; adds a test.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! MCP Tool Definitions
//!
//! Defines community-edition CodeGraph tools for the MCP protocol.
//! Premium tools (security, coupling, similarity, git mining, etc.) are in the pro edition.

use super::protocol::{PropertySchema, Tool, ToolInputSchema};
use std::collections::HashMap;

/// Scoped tool surface selector. The full 42-tool MCP surface is large
/// enough that agents pay non-trivial prompt-context cost listing them;
/// a profile lets the user expose only the subset relevant to their
/// session (memory-heavy notetaking, structural refactoring, etc.).
///
/// All profiles include their named category. `All` is the default and
/// matches pre-0.16.5 behaviour. `Security` filters pro-only tools — on
/// community-edition builds this yields no community tools (only the
/// pro provider's contribution, which is empty by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolProfile {
    /// Every tool (default; no filtering).
    All,
    /// Minimal AI-context toolkit: search, symbol info, AI context.
    Core,
    /// Structural navigation: callers/callees, deps, impact, traverse.
    Graph,
    /// Memory store / search / list / context / stats.
    Memory,
    /// Pro security tools only — community surface is filtered to empty.
    Security,
}

impl ToolProfile {
    pub fn from_str_or_all(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "core" => Self::Core,
            "graph" => Self::Graph,
            "memory" => Self::Memory,
            "security" => Self::Security,
            _ => Self::All,
        }
    }
}

/// Decide whether a community tool (by `name`) belongs to the active
/// profile. Pro tools are filtered separately at the call site.
///
/// Categorisation matches the comment groupings in `get_all_tools()`.
/// Admin tools (reindex / index_*) are only in `All` — exposing them
/// in narrower profiles would let an agent trigger expensive index
/// passes from a session that's only asking memory questions.
pub fn tool_in_profile(name: &str, profile: ToolProfile) -> bool {
    use ToolProfile::*;
    match profile {
        All => true,
        Security => false, // community has no security tools; pro adds them at call site
        Core => matches!(
            name,
            "codegraph_symbol_search"
                | "codegraph_get_symbol_info"
                | "codegraph_get_detailed_symbol"
                | "codegraph_get_ai_context"
                | "codegraph_get_edit_context"
                | "codegraph_get_curated_context"
                | "codegraph_search_by_pattern"
                | "codegraph_search_text"
                | "codegraph_search_by_error"
                | "codegraph_get_index_status"
                | "codegraph_get_index_operation"
        ),
        Graph => matches!(
            name,
            "codegraph_explore"
                | "codegraph_get_callers"
                | "codegraph_get_callees"
                | "codegraph_get_call_graph"
                | "codegraph_get_dependency_graph"
                | "codegraph_analyze_impact"
                | "codegraph_analyze_complexity"
                | "codegraph_traverse_graph"
                | "codegraph_find_circular_deps"
                | "codegraph_find_entry_points"
                | "codegraph_find_hot_paths"
                | "codegraph_find_by_imports"
                | "codegraph_find_by_annotation"
                | "codegraph_find_by_signature"
                | "codegraph_find_implementors"
                | "codegraph_find_dead_imports"
                | "codegraph_get_module_summary"
                | "codegraph_find_related_tests"
                | "codegraph_get_index_status"
                | "codegraph_get_index_operation"
                | "codegraph_pr_context"
        ),
        Memory => {
            name.starts_with("codegraph_memory_")
                || name == "codegraph_index_markdown"
                || name == "codegraph_search_docs"
                || name == "codegraph_list_doc_sources"
                || name == "codegraph_remove_doc_source"
                || name == "codegraph_verify_design"
                || name == "codegraph_design_gaps"
                || name == "codegraph_generate_architecture_doc"
        }
    }
}

/// tools whose evidenceProvenance can compare an expected revision.
const EXPECTED_REVISION_TOOLS: [&str; 8] = [
    "codegraph_explore", "codegraph_get_callers", "codegraph_get_callees", "codegraph_analyze_impact",
    "codegraph_find_related_tests", "codegraph_symbol_search", "codegraph_search_by_pattern",
    "codegraph_search_text",
];

/// tools that accept `filters`.
/// tools that take a natural-language question; their declaration asks the client for English.
const ENGLISH_QUERY_TOOLS: [&str; 5] = ["codegraph_symbol_search", "codegraph_get_curated_context",
    "codegraph_memory_search", "codegraph_search_docs", "codegraph_explore"];
pub(crate) const QUERY_IN_ENGLISH: &str = "Write natural-language questions in English: before calling, translate a question asked in any other language (e.g. Italian) into English, because code, comments and the embedding model are English and the engine does not translate queries. Keep code identifiers, paths and literals exactly as written.";

const FILTER_TOOLS: [&str; 3] = ["codegraph_symbol_search", "codegraph_search_by_pattern", "codegraph_search_text"];

/// Get all available CodeGraph tools
pub fn get_all_tools() -> Vec<Tool> {
    let mut tools = all_tools();
    for tool in tools.iter_mut().filter(|t| EXPECTED_REVISION_TOOLS.contains(&t.name.as_str())) {
        if let Some(properties) = tool.input_schema.properties.as_mut() {
            properties.insert(
                "expectedRevision".to_string(),
                string_prop("Optional full Git revision (40 or 64 hex characters) you expect to be served; the response states revisionComparison match/mismatch/unknown against the served snapshot commit (evidenceProvenance.sourceCommit). No local checkout is read or assumed."),
            );
        }
    }
    for tool in tools.iter_mut().filter(|t| ENGLISH_QUERY_TOOLS.contains(&t.name.as_str())) {
        let description = tool.description.get_or_insert_with(String::new);
        description.push(' ');
        description.push_str(QUERY_IN_ENGLISH);
        if let Some(query) = tool.input_schema.properties.as_mut().and_then(|p| p.get_mut("query")) {
            let text = query.description.get_or_insert_with(String::new);
            if !text.contains("into English") {
                text.push_str(". ");
                text.push_str(QUERY_IN_ENGLISH);
            }
        }
    }
    for tool in tools.iter_mut().filter(|t| FILTER_TOOLS.contains(&t.name.as_str())) {
        if let Some(properties) = tool.input_schema.properties.as_mut() {
            let mut filters = string_prop("Optional corpus filters applied before selection and ranking: includePaths / excludePaths (globs on snapshot-relative paths, * ** ?), languages, categories (production, test, fixture, generated, unknown; rules returned in the response). Omit for the whole corpus.");
            filters.property_type = "object".into();
            properties.insert("filters".to_string(), filters);
        }
    }
    tools
}

/// full-text search over the served snapshot.
fn search_text_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert("pattern".to_string(), string_prop("Text to find (literal by default) or a regex with mode=regex; at most 1024 bytes."));
    properties.insert("mode".to_string(), string_prop("literal (default) or regex (linear-time regex syntax)."));
    properties.insert("caseSensitive".to_string(), boolean_prop("Case-sensitive match (default true).", true));
    properties.insert("contextLines".to_string(), number_prop("Lines of context before and after each match, 0..5 (default 1).", Some(1.0)));
    properties.insert("maxResults".to_string(), number_prop("Maximum matches (files with summary) per answer, 1..1000 (default 100). More are read with offset.", Some(100.0)));
    properties.insert("offset".to_string(), number_prop("Matches (files with summary) to skip (default 0): pass nextOffset of the previous answer, with its servedGeneration, to read the next page.", Some(0.0)));
    properties.insert("summary".to_string(), boolean_prop("Only the files and how many matches each has, most first (default false). Prefer it when a text may be frequent, then search the files that matter with filters.includePaths.", false));
    properties.insert("maxFiles".to_string(), number_prop("Optional maximum number of files to scan.", None));
    properties.insert("timeoutMs".to_string(), number_prop("Deadline in milliseconds, 1..10000 (default 5000).", Some(5000.0)));
    Tool {
        name: "codegraph_search_text".to_string(),
        description: Some("Read-only literal or regex search over the full text of the served snapshot: every admitted file of the indexed generation (sha256 verified), including module-level literals, comments, whole function bodies and files without symbols. USE WHEN: finding every occurrence of a string, error code or configuration key, where symbol and pattern search do not cover the text. Returns matches (path, line, column, text, context) ordered by path and line, hasMore with nextOffset, counts (matches = all of them, returned = of this page, files scanned, matched, excluded by reason) with countQuality exact or lower_bound, status ok / invalid_pattern / unavailable, result matches / page_empty / no_match_complete / no_match_partial and truncation with its recoverable limit. Never reads live files outside the snapshot; excluded files are declared, not covered.".to_owned() + POINTER),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["pattern".to_string()]),
        },
    }
}

fn all_tools() -> Vec<Tool> {
    vec![
        explore_tool(),
        // Analysis Tools (12)
        get_index_status_tool(),
        get_index_operation_tool(),
        get_dependency_graph_tool(),
        get_call_graph_tool(),
        analyze_impact_tool(),
        get_ai_context_tool(),
        get_edit_context_tool(),
        get_curated_context_tool(),
        find_related_tests_tool(),
        get_symbol_info_tool(),
        analyze_complexity_tool(),
        get_module_summary_tool(),
        find_circular_deps_tool(),
        // Search Tools (8)
        symbol_search_tool(),
        find_by_imports_tool(),
        find_by_annotation_tool(),
        find_entry_points_tool(),
        find_hot_paths_tool(),
        traverse_graph_tool(),
        find_by_signature_tool(),
        search_by_pattern_tool(),
        search_text_tool(),
        search_by_error_tool(),
        // Navigation Tools (3)
        get_callers_tool(),
        get_callees_tool(),
        get_detailed_symbol_tool(),
        // Memory Tools (7)
        memory_store_tool(),
        memory_search_tool(),
        memory_get_tool(),
        memory_context_tool(),
        memory_invalidate_tool(),
        memory_list_tool(),
        memory_stats_tool(),
        // Dead Import Analysis (1)
        find_dead_imports_tool(),
        // Ops Struct Tools (1)
        find_implementors_tool(),
        // Admin Tools (3)
        reindex_workspace_tool(),
        index_files_tool(),
        index_directory_tool(),
        // PR / Change Analysis (1)
        pr_context_tool(),
        // Docs Tools (7)
        index_markdown_tool(),
        search_docs_tool(),
        list_doc_sources_tool(),
        remove_doc_source_tool(),
        verify_design_tool(),
        design_gaps_tool(),
        generate_architecture_doc_tool(),
    ]
}

/// R5/R8 pointer appended to impact and search tool descriptions.
const POINTER: &str = " Responses include evidenceProvenance (repositoryId, servedGeneration, sourceCommit, targetRevision, legacy sourceRevision = router target revision, freshness with freshnessScope snapshot_alignment_only, engine, resolver evidence version, effective limits). Prefer codegraph_explore for impact analysis; when the result is partial or the change is a refactoring, complement with local text search, AST or a language server, then validate with tests.";

fn explore_tool() -> Tool {
    let mut properties = HashMap::new();
    for (key, description) in [("repositoryId","Stable UUID of the selected repository"),("query","Question or exact identifier, at most4096 UTF-8 bytes. Before calling, translate natural-language analysis requests from any language into English. Preserve code identifiers, namespaces, paths, literals and structured target selectors exactly. The engine does not translate queries automatically."),("mode","symbol / file / area / flow"),("retrieval","auto / lexical_graph / vector_graph / hybrid_graph / graph_only"),("servedGeneration","Required when target contains NodeId"),("freshnessPolicy","allow_stale / require_aligned"),("budgetPolicy","degrade (default): keep proven core evidence within limits.maxBytes, shortening identities first / strict: return the complete evidence or only the envelope with requiredBytes = fullBytes, never shortened")] {
        properties.insert(key.into(), string_prop(description));
    }
    for key in ["target","limits"] { let mut property=string_prop("Structured selector or bounded limits");property.property_type="object".into();properties.insert(key.into(),property); }
    for key in ["includeSource","includeTests","includeImpact"] { properties.insert(key.into(),boolean_prop("Include this evidence section",true)); }
    Tool { name:"codegraph_explore".into(),description:Some("Read-only evidence from one repository and immutable generation: symbols, snapshot source, resolved paths, dependencies, impact, classified tests and explicit omissions. Before calling, translate natural-language analysis requests from any language into English; preserve code identifiers, namespaces, paths, literals and structured target selectors exactly. The engine does not translate queries automatically. limits.maxBytes bounds the whole serialized response, envelope included (typically 2-3 KB of provenance and diagnostics); under budget pressure the server keeps proven core evidence (pinned endpoints, complete flow paths) by shortening identities (identityTier \"minimal\") before omitting it, and a budget omission may report requiredBytes, a maxBytes that admits the first omitted core unit on retry. Every budget omission reports fullBytes, a maxBytes at which the same request pinned to the same servedGeneration returns everything with no budget omission (fullBytesWithinLimit false above 131072: narrow the request instead). budgetPolicy \"strict\" never shortens: complete evidence or envelope only. Count limits are reported as node_limit, candidate_limit and file_limit: raise limits.maxNodes, maxCandidates or maxFiles, not maxBytes. depth and impact_depth are recoverable with limits.maxDepth (up to 4), impact_node_limit with maxNodes, impact_candidate_limit with maxCandidates, timeout with timeoutMs; each omission carries recoverable (the limit to raise, or false) whenever it fits. Other omission reasons (hub_cap, impact_hub_cap, legacy_call_evidence, impact_legacy_call_evidence, unresolved, impact_unresolved, unresolved_site_cap, unproven_path) are not recoverable with more bytes or limits: complement with local search. Impact (includeImpact) comes from its own incoming traversal of the seeds over proven edges: one impact entry per dependent with relation, direction, depth, path, edgePath, grade resolved_static, callSites, level depends_statically (direct) or potentially_affected (transitive), sameFileAsDirect and alternatePaths; impactCandidates lists legacy Calls without resolver evidence (grade candidate) and unresolved call sites with a compatible name (grade unresolved), never counted as proven; impactFiles marks transitive_only files; impactSummary gives counts of symbols, edges, call sites and files (countQuality exact or lower_bound, countsScope traversal_before_budget, returned per section), staticCompleteness and result non_empty / empty_complete / empty_partial (an empty_partial impact is not evidence of no impact). unresolvedSites is a number of call sites, not of missing callers. evidenceProvenance adds engine, limits and freshnessScope snapshot_alignment_only to provenance: freshness aligned is not completeness of the graph. Lexical and vector retrieval cover symbol names, docstrings, comments and symbol vectors, not full file text. Results do not prove runtime coverage. ".to_owned() + crate::domain::evidence::RECOMMENDED_FLOW),input_schema:ToolInputSchema { schema_type:"object".into(),properties:Some(properties),required:Some(vec!["repositoryId".into(),"query".into()]) } }
}

fn get_index_status_tool() -> Tool {
    Tool {
        name: "codegraph_get_index_status".to_string(),
        description: Some(
            "Reports workspace source revision and index generation, separately from engine build provenance. USE BEFORE interpreting structural search results when checkout alignment matters. Freshness is aligned only when the indexed and current workspace revisions match and both working trees are clean; otherwise it is stale or unknown. Does not trigger indexing.".to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(HashMap::new()),
            required: None,
        },
    }
}

// Helper to create property schema
fn string_prop(description: &str) -> PropertySchema {
    PropertySchema {
        property_type: "string".to_string(),
        description: Some(description.to_string()),
        default: None,
        enum_values: None,
        items: None,
        minimum: None,
        maximum: None,
    }
}

fn number_prop(description: &str, default: Option<f64>) -> PropertySchema {
    PropertySchema {
        property_type: "number".to_string(),
        description: Some(description.to_string()),
        default: default.map(|v| serde_json::json!(v)),
        enum_values: None,
        items: None,
        minimum: None,
        maximum: None,
    }
}

fn boolean_prop(description: &str, default: bool) -> PropertySchema {
    PropertySchema {
        property_type: "boolean".to_string(),
        description: Some(description.to_string()),
        default: Some(serde_json::json!(default)),
        enum_values: None,
        items: None,
        minimum: None,
        maximum: None,
    }
}

fn enum_prop(description: &str, values: Vec<&str>, default: Option<&str>) -> PropertySchema {
    PropertySchema {
        property_type: "string".to_string(),
        description: Some(description.to_string()),
        default: default.map(|v| serde_json::json!(v)),
        enum_values: Some(values.into_iter().map(|s| s.to_string()).collect()),
        items: None,
        minimum: None,
        maximum: None,
    }
}

fn array_prop(description: &str, item_type: &str) -> PropertySchema {
    PropertySchema {
        property_type: "array".to_string(),
        description: Some(description.to_string()),
        default: None,
        enum_values: None,
        items: Some(Box::new(PropertySchema {
            property_type: item_type.to_string(),
            description: None,
            default: None,
            enum_values: None,
            items: None,
            minimum: None,
            maximum: None,
        })),
        minimum: None,
        maximum: None,
    }
}

// === Analysis Tools ===

fn get_dependency_graph_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("The file URI to analyze (e.g., file:///path/to/file.ts)"),
    );
    properties.insert(
        "depth".to_string(),
        number_prop(
            "How many levels of dependencies to traverse (1-10, default: 3)",
            Some(3.0),
        ),
    );
    properties.insert(
        "includeExternal".to_string(),
        boolean_prop(
            "Whether to include external dependencies from node_modules/packages",
            false,
        ),
    );
    properties.insert("direction".to_string(), enum_prop(
        "Direction to analyze: 'imports' (what this file uses), 'importedBy' (what uses this file), or 'both'",
        vec!["imports", "importedBy", "both"],
        Some("both"),
    ));
    properties.insert(
        "summary".to_string(),
        boolean_prop("Return a condensed summary for large graphs", false),
    );

    Tool {
        name: "codegraph_get_dependency_graph".to_string(),
        description: Some("Analyzes file import/dependency relationships. USE WHEN: understanding module architecture, finding circular dependencies, planning refactoring, or tracing import chains. Returns a graph of files connected by import edges. direction='imports' shows what this file depends on, 'importedBy' shows what depends on this file, 'both' shows full picture. depth controls how many levels to traverse (1=direct only). Requires uri parameter (file URI).".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string()]),
        },
    }
}

fn get_call_graph_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop(
            "The file URI containing the function (e.g. file:///Users/me/project/src/main.rs)",
        ),
    );
    properties.insert(
        "line".to_string(),
        number_prop("Line number of the function (0-indexed)", None),
    );
    properties.insert(
        "depth".to_string(),
        number_prop("How many levels deep to traverse the call graph", Some(3.0)),
    );
    properties.insert(
        "direction".to_string(),
        enum_prop(
            "Direction: 'callers' (who calls this), 'callees' (what this calls), or 'both'",
            vec!["callers", "callees", "both"],
            Some("both"),
        ),
    );
    properties.insert(
        "summary".to_string(),
        boolean_prop("Return a condensed summary for large call graphs", false),
    );

    properties.insert("candidateLimit".into(), number_prop("Incoming hypotheses per page (maximum 1000). candidate_count is the total.", Some(100.0)));
    properties.insert("candidateOffset".into(), number_prop("Zero-based offset into ranked incoming hypotheses", Some(0.0)));
    Tool {
        name: "codegraph_get_call_graph".to_string(),
        description: Some("Maps function call relationships showing callers and callees. Input line is zero-based. Incoming name matches are reported separately in candidate_sites and candidate_count, never as verified calls. USE WHEN: tracing execution flow, understanding function usage, finding dead code, or debugging. Returns nodes with name, type, file path, and line range for each caller/callee in the chain. Use depth to control how many levels to traverse. Requires uri and line parameters.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string(), "line".to_string()]),
        },
    }
}

fn analyze_impact_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop(
            "The file URI containing the symbol (e.g. file:///Users/me/project/src/main.rs)",
        ),
    );
    properties.insert(
        "line".to_string(),
        number_prop("Line number of the symbol (0-indexed)", None),
    );
    properties.insert(
        "changeType".to_string(),
        enum_prop(
            "Type of change to analyze",
            vec!["modify", "delete", "rename"],
            Some("modify"),
        ),
    );
    properties.insert(
        "summary".to_string(),
        boolean_prop(
            "Return a condensed summary when many impacts are found",
            false,
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Page size of unresolved_candidates (default 50, at most 500); unresolvedCandidateFiles is always complete", Some(50.0)),
    );
    properties.insert(
        "offset".to_string(),
        number_prop("Offset of the unresolved_candidates page (default 0)", Some(0.0)),
    );
    properties.insert(
        "unverifiedLimit".to_string(),
        number_prop("Page size of unverifiedImpacted (default and at most 2000); counts.unverified_* cover every item", Some(2000.0)),
    );
    properties.insert(
        "unverifiedOffset".to_string(),
        number_prop("Offset of the unverifiedImpacted page (default 0)", Some(0.0)),
    );
    properties.insert(
        "heuristicInImpacted".to_string(),
        boolean_prop("Compatibility with impact contract version 1: also list the heuristic direct dependents in impacted (default false: only in heuristicImpacted)", false),
    );

    Tool {
        name: "codegraph_analyze_impact".to_string(),
        description: Some("Static impact of changing a symbol. USE WHEN: planning refactoring, renaming symbols, deleting code, or assessing risk. Returns (impactContract version 2): impacted (one entry per direct dependent over incoming consumer edges of grade resolved_static or legacy_unverified, with impact_level requires_update / depends_statically / potentially_affected, edge_ids and call_sites), heuristicImpacted (the direct dependents of grade heuristic, same shape: listed apart, never in impacted unless heuristicInImpacted=true asks for the version 1 layout; counts.direct_* still cover every direct dependent), indirect_impacted (two more levels, same-file dependents included, via_node_ids/via_edge_ids), structural_relations (Contains/Defines: never consumers, never breaking), files (direct and transitive_only), counts, completeness (complete/partial and empty_complete vs empty_partial), unresolved_candidates (call sites with a compatible name, not known callers; paged by limit/offset with unresolvedCandidatesPage offset/limit/returned/total/truncated/hasMore, while unresolvedCandidateFiles lists every candidate file with its site count), unverifiedImpacted (one level beyond the candidates of the symbol and of its direct dependents whose name is defined in one file of the same language: grade unverified, never proven, never in impacted or counts.direct_*; paged by unverifiedLimit/unverifiedOffset with unverifiedImpactedPage, counts.unverified_symbols/unverified_files over every item), heuristic direct dependents with a basis (closure_container: the nearest named function of an anonymous closure dependent; decorated_function: functions decorated with the symbol in a file that defines or consumes it; their indirect paths have grade heuristic and the heuristic hop carries no edge), and cross_project (unsupported in an isolated repository runtime; otherwise a name-match heuristic of severity warning). severity breaking means a proven dependent requires an update for rename/delete, never runtime breakage. risk_level is a heuristic with its risk_basis, not a proof of compatibility. Requires uri and line parameters.".to_owned() + POINTER),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string(), "line".to_string()]),
        },
    }
}

fn get_ai_context_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("The file URI to get context for (e.g. file:///Users/me/project/src/main.rs)"),
    );
    properties.insert(
        "line".to_string(),
        number_prop("Line number (0-indexed)", None),
    );
    properties.insert(
        "intent".to_string(),
        enum_prop(
            "What you plan to do with the context. Affects which related code is selected.",
            vec!["explain", "modify", "debug", "test"],
            Some("explain"),
        ),
    );
    properties.insert(
        "maxTokens".to_string(),
        number_prop("Maximum tokens of context to return", Some(4000.0)),
    );

    Tool {
        name: "codegraph_get_ai_context".to_string(),
        description: Some("Gathers comprehensive code context optimized for AI understanding. USE WHEN: explaining code, planning modifications, debugging issues, or writing tests. THIS IS YOUR PRIMARY TOOL for understanding unfamiliar code. Returns: primaryContext (full source code), relatedSymbols (full source or signature-only when budget is tight), imports (file-level module imports), siblingFunctions (other functions in same file with signatures), dependencies, architecture (module, layer, neighbors), and debugHints (complexity, branches, exception handlers, early returns — debug intent only). Intent controls prioritization: 'explain' = dependencies + callers + siblings, 'modify' = tests + callers, 'debug' = call chain + debug hints, 'test' = example tests + mockable dependencies. maxTokens controls budget — high-priority sections get full source, remaining budget fills with signature-only symbols for maximum coverage. Requires uri and line parameters.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string(), "line".to_string()]),
        },
    }
}

fn get_edit_context_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop(
            "The file URI of the code being edited (e.g. file:///Users/me/project/src/main.rs)",
        ),
    );
    properties.insert(
        "line".to_string(),
        number_prop("Line number being edited (0-indexed)", None),
    );
    properties.insert(
        "maxTokens".to_string(),
        number_prop(
            "Maximum tokens of context to return (default: 8000)",
            Some(8000.0),
        ),
    );

    Tool {
        name: "codegraph_get_edit_context".to_string(),
        description: Some("Assembles everything needed to edit code at a specific location in a single call. USE WHEN: you are about to modify, refactor, or fix code and need full context before making changes. PREFER THIS over codegraph_get_ai_context when you are about to write or modify code — it includes callers (impact), tests (what to update), and git history (recent context) that get_ai_context does not. Use get_ai_context instead when you only need to understand or explain code. Returns 5 sections: (1) symbol — full source code of the function/method at the given line, (2) callers — functions that call this symbol (to assess impact of changes), (3) tests — related test functions (to know what to update/run), (4) memories — relevant debug notes, architectural decisions, and known issues, (5) recentChanges — recent git commits that touched this file. EXAMPLE: Before modifying a function's signature, call this to see all callers that would break, tests that need updating, and whether someone recently changed this code. Token budget controls total context size with priority: symbol > callers > tests > memories > git history. Requires uri and line parameters.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string(), "line".to_string()]),
        },
    }
}

fn get_curated_context_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "query".to_string(),
        string_prop("Natural language description of the context needed, or a symbol/module name (e.g., 'authentication logic', 'error handling in the API layer', 'UserService')"),
    );
    properties.insert(
        "uri".to_string(),
        string_prop(
            "Optional file URI to anchor the search — results from this file are prioritized",
        ),
    );
    properties.insert(
        "maxTokens".to_string(),
        number_prop(
            "Maximum tokens of context to return (default: 8000)",
            Some(8000.0),
        ),
    );
    properties.insert(
        "maxSymbols".to_string(),
        number_prop(
            "Maximum number of primary symbols to include (default: 5)",
            Some(5.0),
        ),
    );

    Tool {
        name: "codegraph_get_curated_context".to_string(),
        description: Some("Discovers and assembles context across the entire codebase for a natural language query. USE WHEN: you need to understand a concept, pattern, or subsystem that spans multiple files — e.g., 'how does authentication work?', 'what handles database connections?', 'error handling patterns'. Unlike codegraph_get_ai_context (single symbol) or codegraph_get_edit_context (single location), this searches the whole codebase and curates cross-cutting context. Pipeline: (1) searches for relevant symbols matching query, (2) resolves full source code for top matches, (3) walks dependency graph to find related modules, (4) fetches relevant memories, (5) curates everything within token budget prioritized by relevance. EXAMPLE: query='authentication middleware' returns the auth middleware function source, its callers (routes using it), its dependencies (token verification, user lookup), and any architectural decisions or debug notes about auth.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["query".to_string()]),
        },
    }
}

fn find_related_tests_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("The file URI to find tests for (e.g. file:///Users/me/project/src/main.rs)"),
    );
    properties.insert(
        "line".to_string(),
        number_prop("Line number (0-indexed)", Some(0.0)),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum number of related tests to return", Some(10.0)),
    );

    properties.insert(
        "nodeId".into(),
        string_prop("Exact target node ID; alternative to uri+line"),
    );
    properties.insert(
        "maxUnresolved".to_string(),
        number_prop(
            "How many entries of unresolved_call_sites to list (default 20, at most 500). unresolved_count always gives the number of all of them, unresolved_returned how many are listed when some are left out.",
            Some(20.0),
        ),
    );
    Tool {
        name: "codegraph_find_related_tests".to_string(),
        description: Some("Discovers tests statically related to a symbol. USE WHEN: modifying code to know which tests to run/update or debugging to find test cases. Returns one entry per test identity (name, id, path, line, test_rule) with relationship (strongest) and relationships: proven_direct_call / proven_transitive_call (Calls path with resolver evidence, with path and edgeIds), legacy_unverified_call, name_candidate (unresolved call site with a compatible name), same_file and adjacent_file (naming convention with its rule). counts_by_class and total count unique tests. Static discovery is neither execution nor runtime coverage (discovery.executed=false, runtimeCoverage=false). Accepts nodeId or uri and zero-based line parameters.".to_owned() + POINTER),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn get_symbol_info_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop(
            "The file URI containing the symbol (e.g. file:///Users/me/project/src/main.rs)",
        ),
    );
    properties.insert(
        "line".to_string(),
        number_prop("Line number of the symbol (0-indexed)", None),
    );
    properties.insert(
        "includeReferences".to_string(),
        boolean_prop(
            "Whether to include all references to the symbol. Can be slow on large workspaces.",
            false,
        ),
    );

    Tool {
        name: "codegraph_get_symbol_info".to_string(),
        description: Some("Gets quick metadata about any symbol (function, class, variable, type). USE WHEN: you need to quickly understand what a symbol is, check its signature, or see usage count. FASTER than codegraph_get_ai_context when you only need basic info. Returns: name, kind, signature, visibility, file path, line range, and properties (is_async, is_static, etc.). Set includeReferences=true to also get all reference locations (slower). Requires uri and line parameters.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string(), "line".to_string()]),
        },
    }
}

fn analyze_complexity_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("The file URI to analyze (e.g. file:///Users/me/project/src/main.rs)"),
    );
    properties.insert(
        "line".to_string(),
        number_prop(
            "Optional line number to analyze a specific function (0-indexed)",
            None,
        ),
    );
    properties.insert(
        "threshold".to_string(),
        number_prop(
            "Complexity threshold for flagging (default: 10)",
            Some(10.0),
        ),
    );
    properties.insert(
        "summary".to_string(),
        boolean_prop("Return a condensed summary", false),
    );

    Tool {
        name: "codegraph_analyze_complexity".to_string(),
        description: Some("Measures code complexity metrics for refactoring decisions. USE WHEN: identifying functions that need simplification, reviewing code quality, or prioritizing technical debt. Returns cyclomatic complexity score per function, with name, line range, and file path. Scores >10 typically indicate refactoring candidates, >20 is high complexity. Use threshold to filter — only functions at or above the threshold are returned. Omit line to analyze all functions in a file. Returns: {functions:[{name, complexity, grade, node_id, line_start, line_end, details:{complexity_branches, complexity_loops, complexity_logical_ops, complexity_nesting, complexity_exceptions, complexity_early_returns, lines_of_code}}], summary:{total_functions, average_complexity, max_complexity, above_threshold, threshold, overall_grade}, recommendations:[]} Requires uri parameter. Optionally line for a specific function.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string()]),
        },
    }
}

fn get_module_summary_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "path".to_string(),
        string_prop("Absolute directory path to summarize (e.g. /workspace/src/auth). All graph nodes whose file path starts with this prefix are included."),
    );
    properties.insert(
        "top_n".to_string(),
        number_prop(
            "How many of the most-complex functions to include in the result (default: 5)",
            Some(5.0),
        ),
    );

    Tool {
        name: "codegraph_get_module_summary".to_string(),
        description: Some("Get a high-level summary of a module or directory — file count, function count, language breakdown, top complex functions, and external dependencies. Great for understanding unfamiliar code areas.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["path".to_string()]),
        },
    }
}

// === Search Tools ===

fn symbol_search_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "query".to_string(),
        string_prop("Search query - can be a symbol name, partial name, or descriptive text"),
    );
    properties.insert(
        "symbolType".to_string(),
        enum_prop(
            "Filter results by symbol type",
            vec![
                "function",
                "class",
                "method",
                "variable",
                "interface",
                "type",
                "module",
                "any",
            ],
            Some("any"),
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum number of results to return", Some(20.0)),
    );
    properties.insert(
        "includePrivate".to_string(),
        boolean_prop("Include private/internal symbols in results", true),
    );
    properties.insert(
        "compact".to_string(),
        boolean_prop(
            "Compact mode: return minimal info (name, kind, location) without signatures/docstrings for smaller responses",
            false,
        ),
    );

    Tool {
        name: "codegraph_symbol_search".to_string(),
        description: Some("Searches indexed symbols by name, docstring/comments (BM25) and, when embeddings are ready, semantic similarity. USE WHEN: finding function/class implementations or locating specific functionality. Supports exact names and natural language queries. Each result has matchKind exact_name / exact_qualified_name / exact_name_words / lexical / semantic; exact names (simple, or qualified with . or :: at a segment boundary) and, for a question of two or more words, names made of exactly those words in any naming convention (\"full dispatch request\" -> full_dispatch_request, fullDispatchRequest) are always found before the fuzzy cut and ranked first: exact qualified, exact simple name, name as words, then lexical/semantic by relevance, non-test code before test code on ties (rankingVersion); exactMatches counts the returned exact ones and exactTotal all exact ones before limit; total_matches is the candidate pool before type/visibility filters and limit (it includes fuzzy matches). searchScope declares the perimeter: symbols only, no full-text search of file contents or literals (use local text search for that). For a question of four or more words the response also has lexicalWords and lexicalFiles: the 10 code files (any language, tests included) that git grep -i -w -F on the question words would rank first (distinct words found, then lines with a match, then path), each with words and lines, so a grep-style match is never missing. Returns name, kind, file path, line range, signature and docstring per match. Use compact=true for minimal output. symbolType filters by kind — use 'any' to search all types.".to_owned() + POINTER),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["query".to_string()]),
        },
    }
}

fn find_by_annotation_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "annotation".to_string(),
        string_prop("Annotation name, simple (`Service`) or qualified (`org.springframework.stereotype.Service`); a leading @ is ignored."),
    );
    properties.insert(
        "matchMode".to_string(),
        enum_prop("exact (default): a qualified name matches exactly, a simple name the last segment; contains: case-insensitive substring.", vec!["exact", "contains"], None),
    );
    properties.insert("limit".to_string(), number_prop("Maximum number of results", Some(50.0)));
    Tool {
        name: "codegraph_find_by_annotation".to_string(),
        description: Some("Finds the declarations carrying a Java annotation (e.g. every @Service, @RestController, @Transactional, or a repository @interface). USE WHEN: listing Spring components/endpoints/entities, auditing where an annotation is applied, or finding the users of a custom annotation. Each result is the class, interface, enum, record, method or constructor that owns the use, with the annotated element (type, method, field:<name>, parameter:<name>), the annotation as written and the qualified names it resolves to (annotationTypes); `declarations` lists the repository @interface of that name. Uses of a repository annotation are also References edges (traverse_graph, incoming).".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["annotation".to_string()]),
        },
    }
}

fn find_by_imports_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "moduleName".to_string(),
        string_prop(
            "Name of the module/package to search for (e.g., 'lodash', 'react', './utils')",
        ),
    );
    properties.insert(
        "matchMode".to_string(),
        enum_prop(
            "How to match the module name",
            vec!["exact", "prefix", "contains", "fuzzy"],
            Some("contains"),
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum number of results", Some(50.0)),
    );

    Tool {
        name: "codegraph_find_by_imports".to_string(),
        description: Some("Finds all files importing a specific module or package. USE WHEN: planning library migrations, finding all React component usages, or discovering internal module consumers. Pass the module name via `moduleName` param (e.g., 'vscode', 'lodash', 'react', './utils'). Returns array of files that import the specified module, with file path and import details. matchMode controls matching: 'exact' for full name, 'prefix' for starts-with, 'contains' for substring, 'fuzzy' for approximate matching.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["moduleName".to_string()]),
        },
    }
}

fn find_entry_points_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "entryType".to_string(),
        enum_prop(
            "Type of entry point to find. Default returns architectural entry points (main, http_handler, cli_command, event_handler). Use 'all' to include tests and public API. Use 'test' or 'public' for those specifically.",
            vec![
                "main",
                "http_handler",
                "cli_command",
                "event_handler",
                "test",
                "public",
                "all",
            ],
            None,
        ),
    );
    properties.insert(
        "framework".to_string(),
        string_prop("Filter by framework (e.g., 'express', 'fastapi', 'actix')"),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum number of results", Some(50.0)),
    );
    properties.insert(
        "compact".to_string(),
        boolean_prop(
            "Compact mode: return minimal info (name, kind, location) without signatures/docstrings for smaller responses",
            false,
        ),
    );

    Tool {
        name: "codegraph_find_entry_points".to_string(),
        description: Some("Discovers application entry points and execution starting points. USE WHEN: understanding app architecture, tracing request flow, or finding where to start debugging. START HERE when exploring unfamiliar backend applications. Returns array of entry points with name, kind, file path, line range, and signature. Default returns architectural entry points only (main, HTTP handlers, CLI commands, event handlers). Use entryType='all' to include tests and public API, or 'test'/'public' for those specifically. Default limit 50. Use compact=true for minimal output.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn traverse_graph_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("File URI (e.g. file:///Users/me/project/src/main.rs). Use with line to identify the starting symbol."),
    );
    properties.insert(
        "line".to_string(),
        number_prop(
            "0-based line number of the symbol. Use with uri to identify the starting symbol.",
            None,
        ),
    );
    properties.insert(
        "startNodeId".to_string(),
        string_prop("Internal node ID from symbol_search. Alternative to uri+line."),
    );
    properties.insert(
        "direction".to_string(),
        enum_prop(
            "Direction to traverse edges",
            vec!["outgoing", "incoming", "both"],
            Some("outgoing"),
        ),
    );
    properties.insert(
        "edgeTypes".to_string(),
        array_prop(
            "Types of edges to follow (e.g., ['calls', 'imports'])",
            "string",
        ),
    );
    properties.insert(
        "nodeTypes".to_string(),
        array_prop("Filter results to specific node types", "string"),
    );
    properties.insert(
        "maxDepth".to_string(),
        number_prop("Maximum traversal depth", Some(3.0)),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum number of nodes to return", Some(100.0)),
    );
    properties.insert(
        "summary".to_string(),
        boolean_prop("Return a condensed summary for large graphs", false),
    );

    Tool {
        name: "codegraph_traverse_graph".to_string(),
        description: Some("Advanced graph traversal for complex code exploration. USE WHEN: specialized analysis requiring custom traversal (not covered by get_callers/get_callees/get_dependency_graph). PREFER simpler tools for common cases. Returns nodes and edges discovered during traversal. edgeTypes filters which relationships to follow (e.g., ['calls', 'imports']). nodeTypes filters which node kinds appear in results. Identify start node via uri+line or startNodeId from symbol_search.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn find_by_signature_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "namePattern".to_string(),
        string_prop("Pattern to match function names (supports wildcards like 'get*', '*Handler')"),
    );
    properties.insert(
        "paramCount".to_string(),
        number_prop("Exact number of parameters", None),
    );
    properties.insert(
        "minParams".to_string(),
        number_prop("Minimum number of parameters", None),
    );
    properties.insert(
        "maxParams".to_string(),
        number_prop("Maximum number of parameters", None),
    );
    properties.insert(
        "returnType".to_string(),
        string_prop("Return type to match (e.g., 'Promise', 'Result<T>', 'void')"),
    );
    properties.insert(
        "modifiers".to_string(),
        array_prop(
            "Required modifiers (e.g., ['async'], ['static', 'public'])",
            "string",
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum number of results", Some(50.0)),
    );

    Tool {
        name: "codegraph_find_by_signature".to_string(),
        description: Some("Finds functions matching signature patterns. USE WHEN: searching by structural characteristics rather than names - parameter count, return types, or modifiers. namePattern supports wildcards: 'get*' matches getUser, getData; '*Handler' matches requestHandler. paramCount filters by exact count; use minParams/maxParams for ranges. returnType matches against the function's return type string. modifiers filters by async, static, public, private, etc.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

// === Navigation Tools ===

fn get_callers_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("File URI (e.g. file:///Users/me/project/src/main.rs). Use with line to identify the function."),
    );
    properties.insert(
        "line".to_string(),
        number_prop(
            "0-based line number of the function. Use with uri to identify the function.",
            None,
        ),
    );
    properties.insert(
        "nodeId".to_string(),
        string_prop("Internal node ID from symbol_search. Alternative to uri+line."),
    );
    properties.insert(
        "depth".to_string(),
        number_prop("Depth of caller chain to traverse (default: 1)", Some(1.0)),
    );

    properties.insert(
        "maxUnresolved".to_string(),
        number_prop(
            "How many entries of unresolved_call_sites to list (default 20, at most 500). unresolved_count always gives the number of all of them, unresolved_returned how many are listed when some are left out.",
            Some(20.0),
        ),
    );
    properties.insert(
        "compact".to_string(),
        boolean_prop("Short answer (default false; prefer true to learn who and where): callersByFile lists each file once with its functions (name, nodeId, line and endLine 1-based, calls = lines of the calls) and, only when present, alternatives / unevaluated / unproven (lines), unlocated, depth above 1, status other than resolved_static and via fields; open calls are in unresolvedByFile. Same functions, lines, states and counts as the full answer, without signatures, columns, edge ids and resolver names.", false),
    );
    Tool {
        name: "codegraph_get_callers".to_string(),
        description: Some("Finds functions that call a target function (reverse call graph) through indexed Calls edges. USE WHEN: understanding function usage or finding invocation sites. Returns callers (with resolutionStatus), name_variant_candidates (callers of same-name functions elsewhere: candidates, never proven callers), status/complete and unresolved_count: the number of unresolved call sites outside the target whose callee name is compatible with the target (with depth>1 also with a caller the chain continues from: candidate_for names it), i.e. possible callers, not the number of missing callers; the target's own unresolved sites are outgoing calls (see get_callees). Use depth>1 to trace the caller chain. Identify target via uri+line or nodeId from symbol_search.".to_owned() + POINTER),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn get_callees_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("File URI (e.g. file:///Users/me/project/src/main.rs). Use with line to identify the function."),
    );
    properties.insert(
        "line".to_string(),
        number_prop(
            "0-based line number of the function. Use with uri to identify the function.",
            None,
        ),
    );
    properties.insert(
        "nodeId".to_string(),
        string_prop("Internal node ID from symbol_search. Alternative to uri+line."),
    );
    properties.insert(
        "depth".to_string(),
        number_prop("Depth of callee chain to traverse (default: 1)", Some(1.0)),
    );
    properties.insert(
        "unresolvedOffset".to_string(),
        number_prop(
            "Optional window on unresolved_call_sites: list the open sites from this offset in a stable order (path, line, node, callee), at most 500 per answer; unresolved_next_offset gives the next window. Without it, at most 500 sites are chosen.",
            None,
        ),
    );

    properties.insert(
        "maxUnresolved".to_string(),
        number_prop(
            "How many entries of unresolved_call_sites to list (default 20, at most 500). unresolved_count always gives the number of all of them, unresolved_returned how many are listed when some are left out.",
            Some(20.0),
        ),
    );
    properties.insert(
        "compact".to_string(),
        boolean_prop("Short answer (default false; prefer true to learn who and where): calleesByFile lists each file once with its functions (name, nodeId, line and endLine 1-based, calls = lines of the calls) and, only when present, alternatives / unevaluated / unproven (lines), unlocated, depth above 1, status other than resolved_static and via fields; open calls are in unresolvedByFile. Same functions, lines, states and counts as the full answer, without signatures, columns, edge ids and resolver names.", false),
    );
    Tool {
        name: "codegraph_get_callees".to_string(),
        description: Some("Finds functions called by a target function (forward call graph) through indexed Calls edges. USE WHEN: understanding function dependencies or tracing execution flow. Returns callees (with resolutionStatus), name_variant_candidates (callees of same-name functions elsewhere: candidates only), status/complete and unresolved_count (unresolved call sites, not missing callees). Use depth>1 to trace the callee chain. Identify target via uri+line or nodeId from symbol_search.".to_owned() + POINTER),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn get_detailed_symbol_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop("File URI (e.g. file:///Users/me/project/src/main.rs). Use with line to identify the symbol."),
    );
    properties.insert(
        "line".to_string(),
        number_prop(
            "0-based line number of the symbol. Use with uri to identify the symbol.",
            None,
        ),
    );
    properties.insert(
        "nodeId".to_string(),
        string_prop("Internal node ID from symbol_search. Alternative to uri+line."),
    );
    properties.insert(
        "includeSource".to_string(),
        boolean_prop("Include full source code of the symbol", true),
    );
    properties.insert(
        "includeCallers".to_string(),
        boolean_prop("Include list of callers", true),
    );
    properties.insert(
        "includeCallees".to_string(),
        boolean_prop("Include list of callees", true),
    );

    Tool {
        name: "codegraph_get_detailed_symbol".to_string(),
        description: Some("Gets comprehensive symbol details including source code and relationships. USE WHEN: you need full context about a symbol — source code, callers, callees, complexity, and metadata together. MORE COMPLETE than get_symbol_info but heavier. Returns: symbol (name, kind, signature, visibility, uri, line_range, properties), source (full source code string), callers (array), callees (array). Toggle includeSource/includeCallers/includeCallees to control response size. Identify symbol via uri+line or nodeId.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

// === Memory Tools ===

fn memory_store_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "kind".to_string(),
        enum_prop(
            "Type of memory being stored",
            vec![
                "debug_context",
                "architectural_decision",
                "known_issue",
                "convention",
                "project_context",
            ],
            None,
        ),
    );
    properties.insert(
        "title".to_string(),
        string_prop("Short descriptive title for the memory"),
    );
    properties.insert(
        "content".to_string(),
        string_prop("Main content of the memory"),
    );
    properties.insert(
        "tags".to_string(),
        array_prop("Tags for categorization and search", "string"),
    );
    properties.insert(
        "confidence".to_string(),
        number_prop("Confidence level 0.0-1.0 (default: 1.0)", Some(1.0)),
    );
    properties.insert(
        "agentSource".to_string(),
        string_prop(
            "Optional tag for which AI agent stored this memory \
             (e.g. \"claude\", \"cursor\", \"windsurf\", \"codex\", \"cline\"). \
             Surfaces in codegraph_memory_list output for cross-agent attribution.",
        ),
    );
    properties.insert(
        "problem".to_string(),
        string_prop("For debug_context: describe the problem encountered"),
    );
    properties.insert(
        "solution".to_string(),
        string_prop("For debug_context: describe the solution found"),
    );
    properties.insert(
        "decision".to_string(),
        string_prop("For architectural_decision: the decision made"),
    );
    properties.insert(
        "rationale".to_string(),
        string_prop("For architectural_decision: reasoning behind the decision"),
    );
    properties.insert(
        "description".to_string(),
        string_prop("For known_issue/convention/project_context: detailed description"),
    );
    properties.insert(
        "severity".to_string(),
        enum_prop(
            "For known_issue: severity level",
            vec!["critical", "high", "medium", "low"],
            None,
        ),
    );

    Tool {
        name: "codegraph_memory_store".to_string(),
        description: Some("Persists knowledge for future sessions. USE WHEN: discovering important context worth remembering — debugging insights, architectural decisions, known issues, coding conventions, or project-specific knowledge. Returns the stored memory ID. Each kind has specific optional fields: debug_context uses problem+solution, architectural_decision uses decision+rationale, known_issue uses description+severity. Tags improve future retrieval.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["kind".to_string(), "title".to_string(), "content".to_string()]),
        },
    }
}

fn memory_search_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "query".to_string(),
        string_prop("Search query - supports natural language"),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum results to return", Some(10.0)),
    );
    properties.insert("tags".to_string(), array_prop("Filter by tags", "string"));
    properties.insert(
        "kinds".to_string(),
        array_prop("Filter by memory kinds", "string"),
    );
    properties.insert(
        "currentOnly".to_string(),
        boolean_prop("Only return non-invalidated memories", true),
    );
    properties.insert(
        "codeContext".to_string(),
        array_prop("Code node IDs for proximity boosting", "string"),
    );

    Tool {
        name: "codegraph_memory_search".to_string(),
        description: Some("Searches memories with hybrid BM25 + semantic + graph proximity. USE WHEN: recalling past knowledge — previous debugging sessions, architectural decisions, known issues. ALWAYS SEARCH before starting complex tasks. Returns results array (id, title, content, kind, score, tags, created_at) sorted by relevance. Filter with kinds (debug_context, architectural_decision, known_issue, convention, project_context), tags, or codeContext (node IDs for proximity boosting). Set currentOnly=false to include invalidated memories.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["query".to_string()]),
        },
    }
}

fn memory_get_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert("id".to_string(), string_prop("Memory ID to retrieve"));

    Tool {
        name: "codegraph_memory_get".to_string(),
        description: Some("Retrieves full memory details by ID. USE WHEN: you have a memory ID from search results and need complete content.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["id".to_string()]),
        },
    }
}

fn memory_context_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop(
            "File URI to find relevant memories for (e.g. file:///Users/me/project/src/main.rs)",
        ),
    );
    properties.insert(
        "line".to_string(),
        number_prop("Optional line number for more specific context", None),
    );
    properties.insert(
        "character".to_string(),
        number_prop("Optional character position", None),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum memories to return", Some(5.0)),
    );
    properties.insert(
        "kinds".to_string(),
        array_prop("Filter by memory kinds", "string"),
    );

    Tool {
        name: "codegraph_memory_context".to_string(),
        description: Some("Finds memories relevant to current code location. USE WHEN: starting work on a file/function to see past context. THIS SHOULD BE YOUR FIRST CALL when starting work on unfamiliar code. Returns memories array (id, title, content, kind, score, tags) ranked by relevance to the file/line. Optionally filter by kinds. Provide line for function-level precision.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["uri".to_string()]),
        },
    }
}

fn memory_invalidate_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert("id".to_string(), string_prop("Memory ID to invalidate"));

    Tool {
        name: "codegraph_memory_invalidate".to_string(),
        description: Some("Marks memory as outdated without deleting. USE WHEN: knowledge is superseded, bugs are fixed, decisions are reversed. Maintains history while preventing outdated info from surfacing.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["id".to_string()]),
        },
    }
}

fn memory_list_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "kinds".to_string(),
        array_prop("Filter by memory kinds", "string"),
    );
    properties.insert("tags".to_string(), array_prop("Filter by tags", "string"));
    properties.insert(
        "currentOnly".to_string(),
        boolean_prop("Only show non-invalidated memories", true),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum memories to return", Some(50.0)),
    );
    properties.insert(
        "offset".to_string(),
        number_prop("Offset for pagination", Some(0.0)),
    );

    Tool {
        name: "codegraph_memory_list".to_string(),
        description: Some("Lists memories with filtering and pagination. USE WHEN: browsing available memories or auditing stored knowledge.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn memory_stats_tool() -> Tool {
    Tool {
        name: "codegraph_memory_stats".to_string(),
        description: Some(
            "Get statistics about stored memories - counts by kind, total storage, etc."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: None,
            required: None,
        },
    }
}

// === Admin Tools ===

fn get_index_operation_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert("operationId".to_string(), PropertySchema {
        property_type: "string".to_string(),
        description: Some("UUID of the durable index operation to read without indexing".to_string()),
        default: None, enum_values: None, items: None, minimum: None, maximum: None,
    });
    Tool {
        name: "codegraph_get_index_operation".to_string(),
        description: Some("Read the durable index operation journal and completion acknowledgement without starting or retrying an operation".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(), properties: Some(properties),
            required: Some(vec!["operationId".to_string()]),
        },
    }
}

fn reindex_workspace_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "force".to_string(),
        boolean_prop(
            "Force full reindex — clears the graph and re-parses all files. Default false (incremental — only re-parses files that changed since last index).",
            false,
        ),
    );
    properties.insert("operationId".to_string(), PropertySchema {
        property_type: "string".to_string(),
        description: Some("Optional durable operation UUID; requires force, attempt, scope, expectedModel and snapshots".to_string()),
        default: None, enum_values: None, items: None, minimum: None, maximum: None,
    });
    properties.insert("attempt".to_string(), PropertySchema {
        property_type: "integer".to_string(), description: Some("Correlated attempt number".to_string()),
        default: None, enum_values: None, items: None, minimum: Some(1.0), maximum: Some(3.0),
    });
    properties.insert("scope".to_string(), PropertySchema {
        property_type: "string".to_string(), description: Some("Global published workspace scope".to_string()),
        default: None, enum_values: Some(vec!["global".to_string()]), items: None, minimum: None, maximum: None,
    });
    properties.insert("expectedModel".to_string(), PropertySchema {
        property_type: "string".to_string(), description: Some("Expected embedding model for completion evidence".to_string()),
        default: None, enum_values: Some(vec!["graph-only".to_string(), "bge-small".to_string(), "jina-code-v2".to_string(), "granite-97m".to_string(), "embeddings_small".to_string()]),
        items: None, minimum: None, maximum: None,
    });
    properties.insert("snapshots".to_string(), PropertySchema {
        property_type: "array".to_string(), description: Some("Immutable publisher snapshots: repositoryId, jobId, publishGeneration, commitSha and treeDigest".to_string()),
        default: None, enum_values: None, minimum: None, maximum: None,
        items: Some(Box::new(PropertySchema {
            property_type: "object".to_string(), description: None,
            default: None, enum_values: None, items: None, minimum: None, maximum: None,
        })),
    });

    Tool {
        name: "codegraph_reindex_workspace".to_string(),
        description: Some("Reindex the workspace to refresh the code graph. Default is INCREMENTAL — only re-parses files that changed since last index (much faster). Set force=true for full rebuild when parsers were updated or graph is corrupted.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn index_files_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "paths".to_string(),
        PropertySchema {
            property_type: "array".to_string(),
            description: Some("Array of absolute file paths to add to the index".to_string()),
            default: None,
            enum_values: None,
            items: Some(Box::new(PropertySchema {
                property_type: "string".to_string(),
                description: Some("Absolute file path".to_string()),
                default: None,
                enum_values: None,
                items: None,
                minimum: None,
                maximum: None,
            })),
            minimum: None,
            maximum: None,
        },
    );

    Tool {
        name: "codegraph_index_files".to_string(),
        description: Some("Add or update specific files in the code graph without full reindex. USE WHEN: new files were created, existing files were modified, or you need specific files re-indexed immediately. Removes old data for each file before re-parsing — safe to call on already-indexed files. Resolves cross-file imports and rebuilds search indexes. Much faster than full reindex. Requires paths parameter (array of absolute file paths).".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["paths".to_string()]),
        },
    }
}

fn index_directory_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "path".to_string(),
        string_prop("Absolute path to the directory to add to the index"),
    );
    properties.insert(
        "embed".to_string(),
        boolean_prop(
            "Also build embeddings for similarity search (default: false). Set true for source code you want in find_similar/find_duplicates results. Leave false for reference-only code like kernel headers.",
            false,
        ),
    );

    Tool {
        name: "codegraph_index_directory".to_string(),
        description: Some("Add an entire directory to the code graph without clearing existing data. USE WHEN: you need to explore a new codebase (e.g., kernel headers, another driver's source) alongside already-indexed code. Recursively indexes all supported files, resolves cross-file imports, and rebuilds search indexes. Does NOT clear existing graph data — new files are added alongside. Set embed=true to also build embeddings for similarity tools. Requires path parameter (absolute directory path).".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["path".to_string()]),
        },
    }
}

fn find_implementors_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "structType".to_string(),
        string_prop("Ops struct type name to search (e.g., 'net_device_ops'). If omitted, returns all ops struct registrations."),
    );
    properties.insert(
        "fieldName".to_string(),
        string_prop("Specific field/method name to search (e.g., 'ndo_open'). If omitted, returns all fields for the struct."),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum number of results to return", Some(50.0)),
    );

    Tool {
        name: "codegraph_find_implementors".to_string(),
        description: Some("Find all functions registered as implementations of an ops struct field (e.g., who implements ndo_open in net_device_ops). USE WHEN: exploring driver architecture, finding all implementations of a callback interface, or checking which drivers implement a specific operation. Works with C designated initializers (.field = func patterns). Filter by structType and/or fieldName, or omit both to list all ops struct registrations in the codebase.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn find_circular_deps_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "max_cycle_length".to_string(),
        number_prop(
            "Maximum number of files in a reported cycle (default: 10). Cycles longer than this are omitted.",
            Some(10.0),
        ),
    );
    properties.insert(
        "compact".to_string(),
        boolean_prop(
            "Return a condensed summary (cycle count only) without the full file lists",
            false,
        ),
    );

    Tool {
        name: "codegraph_find_circular_deps".to_string(),
        description: Some("Detect circular import/dependency chains in the codebase. USE WHEN: auditing architecture health, finding import cycles that prevent tree-shaking or module splitting, or diagnosing build/bundler errors caused by circular references. Returns each cycle as an ordered list of file paths with the originating file repeated at the end (e.g. [\"a.rs\", \"b.rs\", \"a.rs\"]). Self-imports are also detected. Use max_cycle_length to cap large cycles. Use compact=true for a quick yes/no answer with counts only.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

// === Docs Tools ===

fn pr_context_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "baseBranch".to_string(),
        string_prop(
            "Base branch to diff against (default: 'main'). The tool runs \
             git diff <baseBranch>...HEAD to find changed files.",
        ),
    );
    properties.insert(
        "compact".to_string(),
        boolean_prop(
            "Compact output — counts only, skip per-symbol detail",
            false,
        ),
    );
    properties.insert(
        "format".to_string(),
        enum_prop(
            "Output format. 'json' (default) returns structured data. \
             'markdown' returns a ready-to-post PR comment (risk summary, \
             blast radius, test gaps, stale docs, suggested reviewers) — \
             ideal for posting directly to a GitHub PR via a CI action.",
            vec!["json", "markdown"],
            Some("json"),
        ),
    );

    Tool {
        name: "codegraph_pr_context".to_string(),
        description: Some(
            "Analyze the current branch's changes against the code graph. \
             Runs git diff to find changed files, then for each changed function: \
             who calls it (blast radius), what tests cover it, which modules are \
             affected. Returns a combined PR review context in one call — \
             replaces manually running analyze_impact + find_related_tests on \
             each file. USE WHEN: reviewing a PR, preparing a commit message, \
             or checking what a branch might break before merging."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn index_markdown_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "path".to_string(),
        string_prop(
            "Absolute path to a local markdown file to index \
             (e.g. /projects/myapp/docs/ARCHITECTURE.md). \
             The file is parsed into heading-tree chunks, embedded, \
             and persisted so future sessions can search it without \
             re-reading. Re-indexing the same path replaces previous chunks.",
        ),
    );
    properties.insert(
        "maxChunkWords".to_string(),
        number_prop(
            "Maximum words per chunk before paragraph-splitting (default: 300). \
             Lower values produce more precise embeddings but more chunks.",
            Some(300.0),
        ),
    );

    Tool {
        name: "codegraph_index_markdown".to_string(),
        description: Some(
            "Index a local markdown file (ARCHITECTURE.md, API_DESIGN.md, etc.) \
             into the persistent docs store. Parses the heading hierarchy, \
             embeds leaf sections, and stores them so codegraph_search_docs can \
             retrieve relevant sections in future sessions without re-reading \
             the file. Returns the list of indexed chunks with their heading paths. \
             USE WHEN: you want the agent to have design context across sessions \
             without burning tokens re-reading the doc every time."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["path".to_string()]),
        },
    }
}

fn search_docs_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "query".to_string(),
        string_prop(
            "Natural-language search query over indexed docs \
             (e.g. \"how does the auth module handle JWT refresh?\")",
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop("Maximum results to return (default: 5)", Some(5.0)),
    );

    Tool {
        name: "codegraph_search_docs".to_string(),
        description: Some(
            "Semantic search over project docs previously indexed via \
             codegraph_index_markdown. Returns matching doc sections with \
             heading-path breadcrumbs (e.g. \"Authentication > JWT > Refresh \
             Token Rotation\"), relevance scores, and source file provenance. \
             USE WHEN: you need design context, architecture decisions, or \
             API specs that were captured in project markdown files. \
             Complements codegraph_memory_search (which stores ad-hoc notes) \
             — this searches structured project documentation."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["query".to_string()]),
        },
    }
}

fn list_doc_sources_tool() -> Tool {
    Tool {
        name: "codegraph_list_doc_sources".to_string(),
        description: Some(
            "List all markdown files that have been indexed into the docs store \
             via codegraph_index_markdown. Returns source file paths. \
             USE WHEN: checking what docs are already indexed before indexing \
             or searching."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(HashMap::new()),
            required: None,
        },
    }
}

fn remove_doc_source_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "source".to_string(),
        string_prop(
            "The source file path to remove (exactly as shown by \
             codegraph_list_doc_sources). All chunks from this source \
             are deleted from the docs store.",
        ),
    );

    Tool {
        name: "codegraph_remove_doc_source".to_string(),
        description: Some(
            "Remove all indexed chunks from a specific source file. \
             Use codegraph_list_doc_sources first to see available sources. \
             USE WHEN: a doc is outdated and you want to clear it before \
             re-indexing, or to clean up the docs store."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["source".to_string()]),
        },
    }
}

fn verify_design_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "source".to_string(),
        string_prop(
            "Source file path of the indexed doc to verify against the code graph \
             (as shown by codegraph_list_doc_sources).",
        ),
    );
    properties.insert(
        "direction".to_string(),
        enum_prop(
            "Verification direction. 'forward' = doc→code (do claimed identifiers exist?). \
             'reverse' = code→doc (are public symbols documented?). \
             'both' = run both directions.",
            vec!["forward", "reverse", "both"],
            Some("forward"),
        ),
    );
    properties.insert(
        "compact".to_string(),
        boolean_prop(
            "Compact output: return only counts + gap items (skip the verified list \
             in forward direction, skip undocumented list in reverse). Dramatically \
             reduces output size for large codebases. Default: false.",
            false,
        ),
    );

    Tool {
        name: "codegraph_verify_design".to_string(),
        description: Some(
            "Cross-reference an indexed design doc against the code graph. \
             Extracts backtick-wrapped identifiers from the doc (e.g. \
             `UserService`, `authenticate()`, `POST /payments`) and checks \
             each against the code graph via symbol search. \
             direction='forward' (default): doc claims → code existence. \
             direction='reverse': public code symbols → doc mentions. \
             direction='both': both directions in one call. \
             Returns verified/unverified with heading-path context. \
             USE WHEN: checking whether the codebase matches the design doc, \
             or after a refactor to see if the doc is still accurate."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["source".to_string()]),
        },
    }
}

fn design_gaps_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "source".to_string(),
        string_prop(
            "Source file path of the indexed doc to check for gaps \
             (as shown by codegraph_list_doc_sources).",
        ),
    );

    Tool {
        name: "codegraph_design_gaps".to_string(),
        description: Some(
            "Find things described in an indexed design doc that don't exist \
             in the code yet. Extracts backtick-wrapped identifiers from the \
             doc and returns ONLY those not found in the code graph. Each gap \
             includes the heading-path context showing which section of the \
             doc describes the missing item. \
             USE WHEN: checking what's left to implement from a design doc, \
             or building a TODO list from an architecture spec."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["source".to_string()]),
        },
    }
}

fn generate_architecture_doc_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "topN".to_string(),
        number_prop(
            "Number of top items per section — hot paths, complex functions per module \
             (default: 10)",
            Some(10.0),
        ),
    );
    properties.insert(
        "scope".to_string(),
        string_prop(
            "Optional directory path to scope the doc to (e.g. \"src/\" or \"crates/codegraph-server/\"). \
             If omitted, covers the entire indexed workspace.",
        ),
    );

    Tool {
        name: "codegraph_generate_architecture_doc".to_string(),
        description: Some(
            "Generate a structured ARCHITECTURE.md from the code graph. Produces \
             a markdown document covering: project overview (file/function/language \
             counts), module breakdown (per-directory summaries with key exports, \
             dependencies, complexity hotspots), hot paths (most-called functions), \
             and architectural concerns (circular deps). The output can be saved \
             to a file and then indexed via codegraph_index_markdown for future \
             verify_design checks. USE WHEN: onboarding to a new codebase, \
             generating initial documentation, or refreshing stale docs."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn find_dead_imports_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "uri".to_string(),
        string_prop(
            "File URI to restrict analysis to a single file (e.g. file:///path/to/foo.rs). \
             Omit to scan the entire indexed workspace.",
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop(
            "Maximum number of dead imports to return (default: 100)",
            Some(100.0),
        ),
    );

    Tool {
        name: "codegraph_find_dead_imports".to_string(),
        description: Some(
            "Find unused imports — modules imported but never referenced by any function in the \
             importing file. USE WHEN: cleaning up import lists, reducing bundle size, or auditing \
             a file before refactoring. Returns dead_imports (confirmed unused, module is in the \
             graph), unresolved_imports (external/third-party modules that could not be verified), \
             total_imports, and dead_count. Provide uri to restrict to one file; omit for a \
             workspace-wide scan. LIMITATIONS: macro-generated call sites and dynamic dispatch \
             may cause false positives."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn find_hot_paths_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "limit".to_string(),
        number_prop(
            "Maximum number of functions to return, sorted by caller score (default: 20)",
            Some(20.0),
        ),
    );

    Tool {
        name: "codegraph_find_hot_paths".to_string(),
        description: Some("Find the most-called functions in the codebase, ranked by caller count. USE WHEN: identifying performance bottlenecks, understanding which functions are central to your codebase, or deciding where to focus optimisation or review effort. Scores each function by incoming Calls edges: direct callers count 1.0, depth-2 callers 0.5, depth-3 callers 0.25. Returns an array of functions with name, file path, line range, direct_callers, transitive_callers, score, and signature. Default limit 20.".to_string()),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

fn search_by_pattern_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "pattern".to_string(),
        string_prop("Regex pattern to search for (e.g. 'unwrap\\(\\)', 'TODO', 'SELECT .* FROM')"),
    );
    properties.insert(
        "scope".to_string(),
        enum_prop(
            "Which node property to search: 'function_body' (body_prefix), 'signature', 'name', 'docstring', or 'any' (all, default)",
            vec!["any", "function_body", "signature", "name", "docstring"],
            Some("any"),
        ),
    );
    properties.insert(
        "node_type".to_string(),
        enum_prop(
            "Filter to a specific node kind: 'function', 'class', or 'any' (all, default)",
            vec!["any", "function", "class"],
            Some("any"),
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop(
            "Maximum number of matches to return (default: 50)",
            Some(50.0),
        ),
    );

    Tool {
        name: "codegraph_search_by_pattern".to_string(),
        description: Some(
            "Regex search over properties of indexed symbols: name, signature, the first 1024 \
             characters of function bodies (body_prefix) and docstrings. USE WHEN: finding code \
             patterns inside symbols (e.g., 'unwrap\\(\\)' calls, SQL queries, error handling). \
             It is not a full-text search: module-level code and literals outside symbols (e.g. \
             message maps), body text beyond the prefix, comments not attached to symbols and \
             unindexed files are never searched; coverage declares this, and an exhaustive text \
             search needs local tools on the checkout at evidenceProvenance.sourceRevision. \
             status is ok or invalid_pattern (an invalid regex is not an empty result). Returns \
             matches with node_id, name, kind, path, line range, matched_in, matched_text \
             (snippet up to 200 chars) and signature, plus returned/hasMore."
                .to_owned() + POINTER,
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: Some(vec!["pattern".to_string()]),
        },
    }
}

fn search_by_error_tool() -> Tool {
    let mut properties = HashMap::new();
    properties.insert(
        "error_type".to_string(),
        string_prop(
            "Specific error type to search for (e.g. \"IoError\", \"ValueError\"). Omit to match any error pattern.",
        ),
    );
    properties.insert(
        "mode".to_string(),
        enum_prop(
            "Which functions to return: \"throws\" (produce errors), \"catches\" (handle errors), \"any\" (both). Default: \"any\".",
            vec!["throws", "catches", "any"],
            Some("any"),
        ),
    );
    properties.insert(
        "limit".to_string(),
        number_prop(
            "Maximum number of functions to return (default: 50)",
            Some(50.0),
        ),
    );

    Tool {
        name: "codegraph_search_by_error".to_string(),
        description: Some(
            "Find functions that throw, catch, or handle specific error types. USE WHEN: \
             understanding error flow, finding where exceptions originate, or auditing error \
             handling coverage. Scans function body_prefix and signature for language-specific \
             error patterns (Rust: Err(/panic!/anyhow, Python: raise/except, JS/TS: throw/catch, \
             Go: errors.New/if err != nil, Java/C#: throw/catch). Optionally filter by a specific \
             error type string and by role (throws vs catches). Returns functions with matched \
             error_patterns and error_role (\"throws\", \"catches\", or \"both\")."
                .to_string(),
        ),
        input_schema: ToolInputSchema {
            schema_type: "object".to_string(),
            properties: Some(properties),
            required: None,
        },
    }
}

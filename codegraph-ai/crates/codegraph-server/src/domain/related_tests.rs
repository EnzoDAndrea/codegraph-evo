// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Rewrites related-test discovery to classify relationships,
//   handle pytest fixtures and lifecycle hooks, report unresolved call sites and diagnostics, and extends tests.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Related test discovery — single source of truth for both LSP and MCP handlers.
//!
//! This module contains the domain logic for finding tests related to a symbol.
//! It has no dependency on tower-lsp, MCP protocol types, or serde_json::Value.

use crate::domain::lookup::{open_calls_to, Lookup};
use crate::ai_query::QueryEngine;
use crate::domain::{node_props, unused_code};
use codegraph::{CodeGraph, NodeId, NodeType};

// ==========================================
// Parameters & Results
// ==========================================

pub(crate) struct FindRelatedTestsParams {
    /// File path (not URI) of the source file.
    pub path: String,
    /// Pre-resolved target node. If None, only same-file and adjacent-file searches run.
    pub target_node_id: Option<NodeId>,
    pub limit: usize,
}

pub(crate) struct RelatedTestEntry {
    pub name: String,
    pub node_id: NodeId,
    /// Strongest relation (legacy field): calls_target > calls_target_indirect >
    /// calls_target_via_fixture > calls_target_unverified > unresolved_call_candidate > same_file >
    /// adjacent_file.
    pub relationship: String,
    /// Raw file path (not URI).
    pub path: String,
    pub line: u32,
    /// every relation to this one test identity, each with its class and evidence.
    pub relations: Vec<serde_json::Value>,
    /// Why the node is a test: is_test_attribute | python_test_prefix | test_name_or_path_convention
    /// | jest_vitest_case.
    pub test_rule: String,
    /// Jest/Vitest role (`test_case`, or for `nonCaseTests` suite / hook /
    /// callback_without_case) and literal title, when the file follows the framework model.
    pub framework_role: Option<String>,
    pub title: Option<String>,
}

/// relation classes, strongest first (legacy `relationship` name, class).
/// `adjacent_file` is the supported naming convention of test frameworks (pytest
/// tests/test_x.py, Jest x.test.ts, Go x_test.go, ...), always with the template that matched.
const CLASSES: [(&str, &str); 7] = [
    ("calls_target", "proven_direct_call"),
    ("calls_target_indirect", "proven_transitive_call"),
    // reached through a framework-invoked fixture (unittest lifecycle, pytest)
    ("calls_target_via_fixture", "proven_lifecycle_fixture"),
    ("calls_target_unverified", "legacy_unverified_call"),
    ("unresolved_call_candidate", "name_candidate"),
    ("same_file", "same_file"),
    ("adjacent_file", "adjacent_file"),
];

fn test_rule(node: &codegraph::Node) -> &'static str {
    if node.properties.get_string("test_framework_role") == Some("test_case") {
        "jest_vitest_case"
    } else if node.properties.get_bool("is_test").unwrap_or(false) {
        "is_test_attribute"
    } else if node.properties.get_string("language") == Some("python") {
        "python_test_prefix"
    } else {
        "test_name_or_path_convention"
    }
}

/// Adds one relation to the test identity, creating the entry on first sight.
fn relate(
    entries: &mut Vec<RelatedTestEntry>,
    index: &mut std::collections::HashMap<NodeId, usize>,
    node_id: NodeId,
    node: &codegraph::Node,
    relationship: &str,
    relation: serde_json::Value,
) {
    let rank = |name: &str| CLASSES.iter().position(|(legacy, _)| *legacy == name).unwrap_or(CLASSES.len());
    let position = *index.entry(node_id).or_insert_with(|| {
        entries.push(RelatedTestEntry {
            name: node_props::name(node).into(),
            node_id,
            relationship: relationship.into(),
            path: node_props::path(node).into(),
            line: node_props::line_start(node),
            relations: Vec::new(),
            test_rule: test_rule(node).into(),
            framework_role: node.properties.get_string("test_framework_role").map(str::to_owned),
            title: node.properties.get_string("test_title").map(str::to_owned),
        });
        entries.len() - 1
    });
    let entry = &mut entries[position];
    if rank(relationship) < rank(&entry.relationship) {
        entry.relationship = relationship.into();
    }
    if !entry.relations.contains(&relation) {
        entry.relations.push(relation);
    }
}

/// Python framework forms that are declared unsupported.
const PYTHON_UNSUPPORTED_FORMS: [&str; 5] = [
    "pytest_autouse", "pytest_fixture_name_alias", "getfixturevalue_dynamic", "unittest_dynamic_setup",
    "fixture_override_by_plugin",
];

/// a pytest fixture function (explicit decorator).
fn pytest_fixture(node: &codegraph::Node) -> bool {
    node.properties.get_string("language") == Some("python")
        && node
            .properties
            .get_string_list_compat("attributes")
            .unwrap_or_default()
            .iter()
            .any(|d| d.starts_with("@pytest.fixture") || d.starts_with("@fixture"))
}

/// a node framework code may invoke implicitly (unittest hook or pytest fixture).
fn lifecycle_hook(node: &codegraph::Node) -> bool {
    node.properties.get_string("language") == Some("python")
        && (matches!(node_props::name(node), "setUp" | "asyncSetUp" | "setUpClass") || pytest_fixture(node))
}

/// hook node -> (requester, lifecycle entry), from `python_lifecycle_fixtures`.
fn lifecycle_index(graph: &CodeGraph) -> std::collections::HashMap<NodeId, Vec<(NodeId, serde_json::Value)>> {
    let mut index: std::collections::HashMap<NodeId, Vec<(NodeId, serde_json::Value)>> = Default::default();
    for (id, node) in graph.iter_nodes() {
        let Some(json) = node.properties.get_string("python_lifecycle_fixtures") else { continue };
        for entry in serde_json::from_str::<Vec<serde_json::Value>>(json).unwrap_or_default() {
            if let Some(hook) = entry["nodeId"].as_u64() {
                index.entry(hook as NodeId).or_default().push((id, entry));
            }
        }
    }
    for requesters in index.values_mut() {
        requesters.sort_by_key(|(id, _)| *id);
    }
    index
}

/// forms of the Jest/Vitest case model that are declared unsupported.
const UNSUPPORTED_FORMS: [&str; 5] = [
    "import_alias", "custom_wrapper", "test_extend", "computed_callee", "conditional_callee",
];

/// the executable case a test-file node belongs to.
enum CaseOwner {
    /// The file does not follow the framework model: previous identity rules.
    Legacy,
    Case(NodeId),
    /// Not an executable case: suite, hook or a function without an owning case.
    NotCase(&'static str),
}

/// Test identities with the Jest/Vitest case model applied per file.
struct TestCollector<'g> {
    graph: &'g CodeGraph,
    tests: Vec<RelatedTestEntry>,
    index: std::collections::HashMap<NodeId, usize>,
    non_cases: Vec<RelatedTestEntry>,
    non_case_index: std::collections::HashMap<NodeId, usize>,
    framework_files: std::collections::HashMap<String, bool>,
    model_applied: bool,
    python_model_applied: bool,
}

impl<'g> TestCollector<'g> {
    fn new(graph: &'g CodeGraph) -> Self {
        Self {
            graph,
            tests: Vec::new(),
            index: Default::default(),
            non_cases: Vec::new(),
            non_case_index: Default::default(),
            framework_files: Default::default(),
            model_applied: false,
            python_model_applied: false,
        }
    }

    /// A file follows the model when one of its functions has a recognized framework role.
    fn framework_file(&mut self, path: &str) -> bool {
        if let Some(known) = self.framework_files.get(path) {
            return *known;
        }
        let graph = self.graph;
        let found = Lookup::of(graph)
            .in_file(path)
            .iter()
            .filter_map(|id| graph.get_node(*id).ok())
            .any(|node| node.properties.get_string("test_framework_role").is_some());
        self.framework_files.insert(path.to_owned(), found);
        found
    }

    fn owner(&mut self, node_id: NodeId, node: &codegraph::Node) -> CaseOwner {
        if pytest_fixture(node) {
            self.python_model_applied = true;
            return CaseOwner::NotCase("pytest_fixture");
        }
        if node.properties.get_string("language") != Some("typescript") || !self.framework_file(node_props::path(node)) {
            return CaseOwner::Legacy;
        }
        let mut current = node_id;
        let mut seen = std::collections::HashSet::new();
        while seen.insert(current) {
            let Ok(current_node) = self.graph.get_node(current) else { break };
            match current_node.properties.get_string("test_framework_role") {
                Some("test_case") => return CaseOwner::Case(current),
                Some("suite") if current == node_id => return CaseOwner::NotCase("suite"),
                Some("hook") if current == node_id => return CaseOwner::NotCase("hook"),
                Some(_) => return CaseOwner::NotCase("callback_without_case"),
                None => {}
            }
            // the enclosing function: Contains function -> function (parser owner)
            let parent = self
                .graph
                .get_neighbors(current, codegraph::Direction::Incoming)
                .unwrap_or_default()
                .into_iter()
                .filter(|id| {
                    self.graph.get_node(*id).is_ok_and(|n| n.node_type == NodeType::Function)
                        && self.graph.get_edges_between(*id, current).unwrap_or_default().into_iter().any(|e| {
                            self.graph.get_edge(e).is_ok_and(|e| e.edge_type == codegraph::EdgeType::Contains)
                        })
                })
                .min();
            match parent {
                Some(parent) => current = parent,
                None => break,
            }
        }
        CaseOwner::NotCase("callback_without_case")
    }

    /// Relates a test-file node: to itself (legacy), to its owning case (with `via`), or to the
    /// non-case list.
    fn relate(&mut self, node_id: NodeId, node: &codegraph::Node, relationship: &str, relation: serde_json::Value) {
        match self.owner(node_id, node) {
            CaseOwner::Legacy => relate(&mut self.tests, &mut self.index, node_id, node, relationship, relation),
            CaseOwner::Case(case) => {
                self.model_applied = true;
                let mut relation = relation;
                if case != node_id {
                    relation["via"] = serde_json::json!({
                        "nodeId": node_id.to_string(), "name": node_props::name(node), "role": "callback",
                        "line": node_props::line_start(node),
                    });
                }
                let Ok(case_node) = self.graph.get_node(case) else { return };
                relate(&mut self.tests, &mut self.index, case, case_node, relationship, relation);
            }
            CaseOwner::NotCase(role) => {
                self.model_applied |= role != "pytest_fixture";
                relate(&mut self.non_cases, &mut self.non_case_index, node_id, node, relationship, relation);
                let position = self.non_case_index[&node_id];
                self.non_cases[position].framework_role = Some(role.into());
            }
        }
    }
}

pub(crate) struct FindRelatedTestsResult {
    pub tests: Vec<RelatedTestEntry>,
    /// test-file functions that are not executable cases (suites, hooks,
    /// callbacks without an owning case); outside `tests`, `total` and `counts_by_class`.
    pub non_case_tests: Vec<RelatedTestEntry>,
    pub unresolved_call_sites: Vec<serde_json::Value>,
    pub truncated: bool,
    pub total: usize,
    pub complete: bool,
    pub unresolved_count: usize,
    pub status: String,
    pub diagnostics: Vec<String>,
    /// Unique tests per relation class (a test with several relations counts in each).
    pub counts_by_class: serde_json::Value,
    /// Static discovery is neither execution nor runtime coverage.
    pub discovery: serde_json::Value,
}

// ==========================================
// Core Domain Function
// ==========================================

/// Find tests related to a symbol or file.
///
/// Strategy:
/// 1. If a target symbol is found, search for test entry points that call it
///    (via QueryEngine callee traversal, depth 3).
/// 2. Search for test functions in the same file.
/// 3. Search for test functions in adjacent test files (foo.test.ts, tests/foo.rs, etc).
pub(crate) async fn find_related_tests(
    graph: &CodeGraph,
    query_engine: &QueryEngine,
    params: FindRelatedTestsParams,
) -> FindRelatedTestsResult {
    let limit = params.limit;
    let mut depth_truncated = false;
    let returns = query_engine.candidate_returns();
    let mut collector = TestCollector::new(graph);
    // ordered: its open sites are listed
    let mut traversed = std::collections::BTreeSet::<NodeId>::new();

    // Stage 1: test functions calling the target, with the exact edge path. A path is proven
    // only when every hop has a Calls edge with resolver evidence 1.
    if let Some(target_id) = params.target_node_id {
        let call_edge = |caller: NodeId, callee: NodeId| -> Option<(codegraph::EdgeId, bool)> {
            let mut best: Option<(codegraph::EdgeId, bool)> = None;
            for id in graph.get_edges_between(caller, callee).unwrap_or_default() {
                let Ok(edge) = graph.get_edge(id) else { continue };
                if edge.edge_type != codegraph::EdgeType::Calls {
                    continue;
                }
                let proven = edge.properties.get_int("resolver_evidence_version") == Some(1);
                if best.is_none_or(|(_, p)| proven && !p) {
                    best = Some((id, proven));
                }
            }
            best
        };
        let mut queue = std::collections::VecDeque::from([(target_id, 0usize, vec![target_id], Vec::<codegraph::EdgeId>::new(), true, Vec::<serde_json::Value>::new())]);
        let mut visited = std::collections::HashSet::from([target_id]);
        let mut lifecycle: Option<std::collections::HashMap<NodeId, Vec<(NodeId, serde_json::Value)>>> = None;
        while let Some((callee, depth, nodes, edges, proven, hops)) = queue.pop_front() {
            let mut callers = graph
                .get_neighbors(callee, codegraph::Direction::Incoming)
                .unwrap_or_default();
            callers.sort_unstable();
            callers.dedup();
            // requesters of a framework-invoked hook are an implicit step, never a Calls edge
            let mut steps: Vec<(NodeId, Option<(codegraph::EdgeId, bool)>, Option<serde_json::Value>)> = callers
                .into_iter()
                .filter_map(|caller| call_edge(caller, callee).map(|edge| (caller, Some(edge), None)))
                .collect();
            if graph.get_node(callee).is_ok_and(lifecycle_hook) {
                let index = lifecycle.get_or_insert_with(|| lifecycle_index(graph));
                for (requester, entry) in index.get(&callee).into_iter().flatten() {
                    steps.push((*requester, None, Some(entry.clone())));
                }
            }
            if depth >= 3 {
                depth_truncated |= steps.iter().any(|(id, _, _)| !visited.contains(id));
                continue;
            }
            for (caller, edge, hop) in steps {
                if !visited.insert(caller) {
                    continue;
                }
                traversed.insert(caller);
                let mut path = vec![caller];
                path.extend(&nodes);
                let mut path_edges = Vec::new();
                path_edges.extend(edge.map(|(id, _)| id));
                path_edges.extend(&edges);
                let path_proven = proven && edge.is_none_or(|(_, hop_proven)| hop_proven);
                let mut path_hops = hops.clone();
                if let Some(entry) = hop {
                    path_hops.push(serde_json::json!({
                        "requester": caller.to_string(), "hook": callee.to_string(),
                        "hookName": entry["qualifiedName"], "rule": entry["rule"], "scope": entry.get("scope"),
                    }));
                }
                if let Ok(node) = graph.get_node(caller) {
                    if unused_code::is_test_node(node) {
                        let (relationship, class) = match (path_proven, depth, path_hops.is_empty()) {
                            (true, 0, true) => ("calls_target", "proven_direct_call"),
                            (true, _, true) => ("calls_target_indirect", "proven_transitive_call"),
                            (true, _, false) => ("calls_target_via_fixture", "proven_lifecycle_fixture"),
                            (false, _, _) => ("calls_target_unverified", "legacy_unverified_call"),
                        };
                        let mut relation = serde_json::json!({
                            "class": class, "depth": depth + 1,
                            "path": path.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
                            "edgeIds": path_edges.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
                        });
                        if !path_hops.is_empty() {
                            relation["lifecycleHops"] = serde_json::json!(path_hops);
                            collector.python_model_applied = true;
                        }
                        collector.relate(caller, node, relationship, relation);
                    }
                }
                queue.push_back((caller, depth + 1, path, path_edges, path_proven, path_hops));
            }
        }
    }

    // Stage 2: test functions in the same file (weak discovery: they need not exercise it).
    let lookup = Lookup::of(graph);
    {
        for &node_id in lookup.in_file(&params.path) {
            if Some(node_id) == params.target_node_id {
                continue;
            }
            if let Ok(node) = graph.get_node(node_id) {
                if node.node_type == NodeType::Function && unused_code::is_test_node(node) {
                    collector.relate(node_id, node, "same_file",
                        serde_json::json!({"class":"same_file","rule":"test function in the target file"}));
                }
            }
        }
    }

    // Stage 3: test functions in adjacent test files, with the naming convention that matched.
    let test_path_patterns = unused_code::generate_test_path_patterns(&params.path);
    let templates = std::path::Path::new(&params.path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| unused_code::generate_test_path_patterns(&format!("{{dir}}/{{stem}}.{ext}")))
        .unwrap_or_default();
    for (position, test_path) in test_path_patterns.iter().enumerate() {
        {
            for &node_id in lookup.in_file(test_path) {
                if let Ok(node) = graph.get_node(node_id) {
                    if node.node_type == NodeType::Function && unused_code::is_test_node(node) {
                        collector.relate(node_id, node, "adjacent_file", serde_json::json!({
                            "class":"adjacent_file",
                            "rule": templates.get(position).cloned().unwrap_or_else(|| test_path.clone()),
                        }));
                    }
                }
            }
        }
    }

    let found = params
        .target_node_id
        .map(|id| graph.get_node(id).is_ok())
        .unwrap_or(false);
    if let Some(target_id) = params.target_node_id {
        traversed.insert(target_id);
    }
    let mut unresolved_call_sites = Vec::new();
    let mut unresolved_count = 0usize;
    let mut relevant_paths = std::collections::HashSet::new();
    for id in &traversed {
        let Ok(node) = graph.get_node(*id) else {
            continue;
        };
        let stored = node.properties.get_int("unresolved_count").unwrap_or(0).max(0) as usize;
        relevant_paths.insert(node_props::path(&node).to_string());
        let sites = node
            .properties
            .get_string("unresolved_call_sites")
            .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
            .unwrap_or_default();
        unresolved_count += stored.max(sites.len());
        for site in sites {
            let mut entry = serde_json::json!({
                "resolutionStatus": crate::domain::candidate::outgoing(&site, node_props::language(node)),
                "node_id": id.to_string(),
                "symbol": node_props::name(&node),
                "path": node_props::path(&node),
                "callee": site.get("callee"),
                "line": site.get("line"),
            });
            crate::domain::candidate::evidence(&mut entry, &site);
            unresolved_call_sites.push(entry);
        }
    }
    if let Some(target_id) = params.target_node_id {
        if let Ok(target) = graph.get_node(target_id) {
            let target_name = node_props::name(&target);
            let simple = node_props::simple_callee_name(target_name);
            let target_simple = simple.as_str();
            let lang = node_props::language(target);
            let insensitive = node_props::is_case_insensitive_language(lang);
            for id in lookup.open_callers([target_simple], insensitive) {
                let Ok(node) = graph.get_node(id) else { continue };
                if node.node_type != NodeType::Function || traversed.contains(&id) {
                    continue;
                }
                let fold = insensitive && node_props::language(node) == lang;
                let named = |callee: &str| callee == target_name
                    || (!target_simple.is_empty() && node_props::simple_names_match(&node_props::simple_callee_name(callee), target_simple, fold));
                let node_sites = open_calls_to(node, named);
                for site in node_sites {
                    // a proven external/builtin receiver is not a homonym of the target
                    if crate::domain::candidate::external_for(&site, node, target) {
                        continue;
                    }
                    let callee = site.get("callee").and_then(|value| value.as_str()).unwrap_or("");
                    {
                        unresolved_count += 1;
                        relevant_paths.insert(node_props::path(node).to_string());
                        let mut relation = serde_json::json!({
                            "target_id":target_id.to_string(), "callee":callee, "line":site.get("line"),
                        });
                        crate::domain::candidate::annotate(&mut relation, node, target, &site, &returns);
                        if unused_code::is_test_node(node) {
                            relation["class"] = "name_candidate".into();
                            collector.relate(id, node, "unresolved_call_candidate", relation.clone());
                        }
                        relation["node_id"] = id.to_string().into();
                        relation["symbol"] = node_props::name(node).into();
                        relation["path"] = node_props::path(node).into();
                        relation["relation"] = "unresolved_name_candidate".into();
                        unresolved_call_sites.push(relation);
                    }
                }
            }
        }
    }
    let model_applied = collector.model_applied;
    let python_model_applied = collector.python_model_applied;
    let mut tests = collector.tests;
    let mut non_case_tests = collector.non_cases;
    // paginate after evidence ranking. Lexical order breaks ties only.
    let target = params.target_node_id.and_then(|id| graph.get_node(id).ok());
    let owner = target.and_then(|node| {
        let qualified = node.properties.get_string("qualified_name").unwrap_or_else(|| node_props::name(node));
        qualified.rsplit([':', '.', '/', '#', '\\']).filter(|part| !part.is_empty()).nth(1)
    });
    tests.sort_by_cached_key(|t| {
        let strength = CLASSES.iter().position(|(relation, _)| *relation == t.relationship).unwrap_or(CLASSES.len());
        let node = graph.get_node(t.node_id).ok();
        let same_language = target.zip(node).is_some_and(|(a,b)| node_props::language(a) == node_props::language(b));
        let contextual = owner.is_some_and(|owner| {
            let body = node.and_then(|n| n.properties.get_string("test_terms").or_else(|| n.properties.get_string("body_prefix"))).unwrap_or("");
            [body, &t.name, &t.path].iter().any(|text| text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == owner))
        });
        (strength, !same_language, t.relations.iter().map(crate::domain::candidate::priority).min().unwrap_or(5) >= 7, !contextual, t.relations.iter().map(crate::domain::candidate::priority).min(), t.path.clone(), t.name.clone(), t.node_id)
    });
    non_case_tests.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)).then(a.node_id.cmp(&b.node_id)));
    let total = tests.len();
    let mut counts_by_class = serde_json::Map::new();
    for (_, class) in CLASSES {
        let count = tests
            .iter()
            .filter(|t| t.relations.iter().any(|r| r["class"] == class))
            .count();
        counts_by_class.insert(class.into(), serde_json::json!(count));
    }
    let truncated = total > limit || depth_truncated;
    tests.truncate(limit);
    let parse_errors = !lookup.parse_errors().is_empty();
    let complete = found && unresolved_count == 0 && !parse_errors && !truncated;
    let mut discovery = serde_json::json!({
        "kind": "static_discovery",
        "executed": false,
        "runtimeCoverage": false,
        "note": "relations are static evidence; they neither run tests nor measure coverage",
        "uniqueTests": total,
        "dedup": "node id (one test identity, all its relations)",
    });
    if model_applied {
        discovery["testIdentityModel"] = serde_json::json!("jest_vitest_cases_v1");
        discovery["dedup"] = serde_json::json!("executable case node id; nested callbacks attributed to their case with via");
        discovery["nonCaseTests"] = serde_json::json!(non_case_tests.len());
        discovery["unsupportedForms"] = serde_json::json!(UNSUPPORTED_FORMS);
    }
    if python_model_applied {
        discovery["pythonLifecycleModel"] = serde_json::json!("unittest_pytest_explicit_v1");
        discovery["pythonUnsupportedForms"] = serde_json::json!(PYTHON_UNSUPPORTED_FORMS);
        discovery["nonCaseTests"] = serde_json::json!(non_case_tests.len());
    }
    FindRelatedTestsResult {
        tests,
        non_case_tests,
        unresolved_call_sites,
        truncated,
        total,
        complete,
        unresolved_count,
        status: if !found {
            "target_not_found"
        } else if truncated {
            "truncated"
        } else if complete {
            "complete"
        } else {
            "partial"
        }
        .into(),
        diagnostics: related_test_diagnostics(complete, unresolved_count, truncated, parse_errors),
        counts_by_class: serde_json::Value::Object(counts_by_class),
        discovery,
    }
}

fn related_test_diagnostics(
    complete: bool,
    unresolved_count: usize,
    truncated: bool,
    parse_errors: bool,
) -> Vec<String> {
    let mut diagnostics = Vec::new();
    if unresolved_count > 0 {
        diagnostics.push(format!(
            "{unresolved_count} unresolved call site(s) or name-matched candidate(s); inspect unresolved_call_sites, which are not proven call edges"
        ));
    }
    if truncated {
        diagnostics.push("Related-test traversal reached its depth or result limit".into());
    }
    if parse_errors {
        diagnostics.push("A source file in the target scope contains parse errors".into());
    }
    if !complete && diagnostics.is_empty() {
        diagnostics.push("Related-test completeness could not be certified".into());
    }
    diagnostics
}

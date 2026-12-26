// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! bounded retrieval and evidence over one immutable view.
use super::*;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Component, Path};

// Published once with the reader's generation. Query holds one Arc through all
// stages and never scans or waits on the mutable graph.
#[derive(Default)]
pub(super) struct ExploreView {
    pub(super) returns: Arc<crate::domain::candidate::Returns>,
    symbols: HashMap<NodeId, (SymbolInfo, String, String)>,
    neighbors: HashMap<NodeId, Vec<NodeId>>,
    // compact rows, written as JSON only for the edges and sites a request returns
    edges: HashMap<(NodeId, NodeId), Vec<EdgeRow>>,
    unresolved: HashMap<NodeId, Box<str>>,
    // proven dependents per node (sorted), legacy Calls lacking evidence1 per target
    // (candidates, never proven) and unresolved call sites by simple callee name.
    incoming: HashMap<NodeId, Vec<NodeId>>,
    legacy_in: HashMap<NodeId, Vec<(NodeId, u64, Option<i64>)>>,
    unresolved_by_name: HashMap<String, Vec<(NodeId, usize)>>,
    // language of the nodes of a case-insensitive language, and their sites by lowercase name
    case_insensitive: HashMap<NodeId, String>,
    unresolved_by_folded_name: HashMap<String, Vec<(NodeId, usize)>>,
    text: Arc<TextIndex>,
    names: planner::Names,
    source_root: Option<String>,
    source_manifest: Value,
    unverified_calls: usize,
}
/// One consumer edge between two symbols.
struct EdgeRow {
    id: u64,
    kind: codegraph::EdgeType,
    line: Option<i64>,
    resolver: Arc<str>,
    version: Option<i64>,
}

/// The fields of an open call site only the C++ resolver reads: never kept or returned by the queries.
const RESOLVER_FIELDS: [&str; 3] = ["receiverExpr", "receiverExprArrow", "argumentExprs"];

impl ExploreView {
    /// The proven edges `source` → `target`, by type, line and id.
    pub(super) fn edge_values(&self, source: NodeId, target: NodeId) -> Vec<Value> {
        self.edges.get(&(source, target)).into_iter().flatten().map(|e| {
            json!({"edgeId":e.id,"source":source,"target":target,"type":format!("{:?}", e.kind),
                "evidence":"resolved_static","location":{"path":self.symbols[&source].1,"line":e.line},
                "resolver":&*e.resolver,"resolverEvidenceVersion":e.version})
        }).collect()
    }

    /// The open call sites of `caller` as they are stored, in source order.
    pub(super) fn raw_sites(&self, caller: NodeId) -> Vec<&serde_json::value::RawValue> {
        self.unresolved.get(&caller).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default()
    }

    /// The open call sites of `caller`, in source order.
    pub(super) fn sites(&self, caller: NodeId) -> Vec<Value> {
        self.unresolved.get(&caller).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default()
    }

    pub(super) fn build(engine: &QueryEngine, graph: &CodeGraph, text: Arc<TextIndex>) -> Self {
        let root = std::env::var("CODEGRAPH_WORKSPACE_ROOT").unwrap_or_default();
        let source_root = std::env::var("CODEGRAPH_SOURCE_SNAPSHOT_ROOT").ok();
        let source_manifest = source_root
            .as_ref()
            .and_then(|root| Path::new(root).parent())
            .and_then(|root| std::fs::read(root.join("sources-manifest.json")).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        let mut view = Self {
            text,
            source_root,
            source_manifest,
            ..Self::default()
        };
        let mut factories = HashSet::new();
        for (id, node) in graph.iter_nodes() {
            let language = crate::domain::node_props::language(node);
            if crate::domain::node_props::is_case_insensitive_language(language) {
                view.case_insensitive.insert(id, language.to_owned());
            }
            if let Some(symbol) = engine.node_to_symbol_info(graph, id) {
                if let Some(path) = relative(&symbol.location.file, &root) {
                    let q = node
                        .properties
                        .get_string("qualified_name")
                        .unwrap_or(&symbol.name)
                        .to_owned();
                    view.symbols.insert(id, (symbol, path, q));
                }
            }
            if let Some(mut sites) = node
                .properties
                .get_string("unresolved_call_sites")
                .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
            {
                // Include file/class holders for non-explore MCP tools. Explore
                // itself only dereferences ids present in its scoped symbols.
                {
                    let fold = crate::domain::node_props::is_case_insensitive_language(
                        crate::domain::node_props::language(node));
                    for (index, site) in sites.iter().enumerate() {
                        if let Some(callee) = site.get("callee").and_then(Value::as_str) {
                            // the simple-name helper of callers and impact
                            let name = crate::domain::node_props::simple_callee_name(callee);
                            if !name.is_empty() {
                                if fold {
                                    view.unresolved_by_folded_name.entry(name.to_ascii_lowercase()).or_default().push((id, index));
                                }
                                view.unresolved_by_name.entry(name).or_default().push((id, index));
                            }
                        }
                    }
                }
                for site in &mut sites {
                    crate::domain::candidate::Returns::factories(site, &mut factories);
                    if let Some(fields) = site.as_object_mut() {
                        for key in RESOLVER_FIELDS {
                            fields.remove(key);
                        }
                    }
                }
                if !sites.is_empty() {
                    view.unresolved.insert(id, serde_json::to_string(&sites).unwrap_or_default().into_boxed_str());
                }
            }
        }
        let mut resolvers: HashMap<String, Arc<str>> = HashMap::new();
        for (id, edge) in graph.iter_edges() {
            let (source, target) = (edge.source_id, edge.target_id);
            if !view.symbols.contains_key(&source) || !view.symbols.contains_key(&target) {
                continue;
            }
            let kind = format!("{:?}", edge.edge_type);
            // consumer edges only; Contains/Defines are structure. Extends was missing
            // (the old list named a nonexistent "Inherits"), dropping subclasses from impact.
            if ![
                "Calls", "Imports", "ImportsFrom", "Extends", "References", "Implements",
                "Instantiates", "Invokes", "Uses",
            ]
            .contains(&kind.as_str())
            {
                continue;
            }
            if kind == "Calls" && edge.properties.get_int("resolver_evidence_version") != Some(1) {
                view.unverified_calls += 1;
                view.legacy_in.entry(target).or_default().push((source, id, edge.properties.get_int("call_site_line")));
                continue;
            }
            view.incoming.entry(target).or_default().push(source);
            view.neighbors.entry(source).or_default().push(target);
            view.neighbors.entry(target).or_default().push(source);
            let resolver = edge.properties.get_string("resolver").unwrap_or("legacy_static_graph");
            let resolver = resolvers.entry(resolver.to_owned()).or_insert_with(|| Arc::from(resolver)).clone();
            view.edges.entry((source,target)).or_default().push(EdgeRow {
                id,
                kind: edge.edge_type,
                line: edge.properties.get_int("call_site_line"),
                resolver,
                version: edge.properties.get_int("resolver_evidence_version"),
            });
        }
        view.names = planner::Names::build(&view.symbols);
        for neighbors in view.neighbors.values_mut().chain(view.incoming.values_mut()) {
            neighbors.sort_unstable();
            neighbors.dedup();
        }
        for sources in view.incoming.values_mut() {
            sources.sort_by(|a, b| {
                view.symbols[a].1.cmp(&view.symbols[b].1)
                    .then_with(|| view.symbols[a].2.cmp(&view.symbols[b].2))
                    .then_with(|| a.cmp(b))
            });
        }
        for legacy in view.legacy_in.values_mut() {
            legacy.sort_by_key(|(source, edge, _)| (*source, *edge));
        }
        view.returns = Arc::new(crate::domain::candidate::Returns::named(graph, &factories));
        let degrees: HashMap<_, _> = view
            .neighbors
            .iter()
            .map(|(id, list)| (*id, list.len()))
            .collect();
        for neighbors in view.neighbors.values_mut() {
            neighbors.sort_by(|a, b| {
                degrees
                    .get(a)
                    .cmp(&degrees.get(b))
                    .then_with(|| view.symbols[a].1.cmp(&view.symbols[b].1))
                    .then_with(|| view.symbols[a].2.cmp(&view.symbols[b].2))
                    .then_with(|| {
                        view.symbols[a]
                            .0
                            .location
                            .line
                            .cmp(&view.symbols[b].0.location.line)
                    })
            });
        }
        for edges in view.edges.values_mut() {
            edges.sort_by_cached_key(|e| (format!("{:?}", e.kind), e.line, e.id));
            edges.shrink_to_fit();
        }
        view
    }
}

#[path = "explore_plan.rs"]
mod planner;
#[path = "explore_glossary.rs"]
mod glossary;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    repository_id: String,
    query: String,
    #[serde(default = "area")]
    mode: String,
    #[serde(default)]
    target: Value,
    #[serde(default)]
    served_generation: Option<String>,
    #[serde(default = "auto")]
    retrieval: String,
    #[serde(default)]
    limits: Limits,
    #[serde(default = "yes")]
    include_source: bool,
    #[serde(default = "yes")]
    include_tests: bool,
    #[serde(default = "yes")]
    include_impact: bool,
    #[serde(default = "stale")]
    freshness_policy: String,
    #[serde(default)]
    provenance: Value,
    // degrade (default) or strict.
    #[serde(default = "degrade")]
    budget_policy: String,
    /// optional full revision the client expects to be served.
    #[serde(default)]
    expected_revision: Option<Value>,
}
fn degrade() -> String {
    "degrade".into()
}
fn area() -> String {
    "area".into()
}
fn auto() -> String {
    "auto".into()
}
fn stale() -> String {
    "allow_stale".into()
}
fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct Limits {
    max_candidates: usize,
    max_nodes: usize,
    max_depth: usize,
    max_files: usize,
    max_bytes: usize,
    timeout_ms: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_candidates: 40,
            max_nodes: 160,
            max_depth: 2,
            max_files: 12,
            max_bytes: 49152,
            timeout_ms: 5000,
        }
    }
}
fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.contains('\0')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}
fn relative(path: &str, root: &str) -> Option<String> {
    let path = Path::new(path).strip_prefix(root).ok()?.to_str()?;
    safe_path(path).then(|| path.to_string())
}
fn source_range(
    lines: &[&str],
    first: usize,
    last: usize,
    digest: &str,
    already_truncated: bool,
) -> Value {
    let mut snippet = String::with_capacity(4096);
    let mut end = first;
    let mut truncated = already_truncated;
    for (offset, line) in lines[first - 1..last].iter().enumerate() {
        let separator = usize::from(offset > 0);
        if snippet.len() + separator >= 4096 {
            truncated = true;
            break;
        }
        if separator > 0 {
            snippet.push('\n');
        }
        let remaining = 4096 - snippet.len();
        let prefix = codegraph_parser_api::truncate_at_char_boundary(line, remaining);
        snippet.push_str(prefix);
        end = first + offset;
        if prefix.len() != line.len() {
            truncated = true;
            break;
        }
    }
    json!({"startLine":first,"endLine":end,"text":snippet,"sourceDigest":digest,"truncated":truncated})
}

/// what stands for every elapsed time while the evidence is fitted into `maxBytes`: as many digits
/// as the longest allowed run, so that a slower run never leaves out a unit that a faster one admits.
const TIME_WIDTH: u64 = 10000;
/// The same for the moment the router looked at the repository (`provenance.observedAt`, seconds with up to 7 decimals).
const MOMENT_WIDTH: f64 = 1700000000.1234567;

fn wrapped_bytes(value: &Value) -> usize {
    let result = crate::mcp::protocol::ToolCallResult {
        meta: None,
        content: vec![crate::mcp::protocol::ToolResultContent::Text {
            text: value.to_string(),
        }],
        is_error: None,
    };
    serde_json::to_vec(&result).unwrap().len()
}
fn evidence_paths(
    seeds: &[NodeId],
    relations: &[Value],
    depth: usize,
    incoming: bool,
    calls_only: bool,
) -> HashMap<NodeId, Vec<NodeId>> {
    let mut adjacency: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for edge in relations {
        if calls_only && edge["type"] != "Calls" {
            continue;
        }
        let (Some(source), Some(target)) = (edge["source"].as_u64(), edge["target"].as_u64())
        else {
            continue;
        };
        let (from, to) = if incoming {
            (target, source)
        } else {
            (source, target)
        };
        adjacency.entry(from).or_default().push(to);
    }
    for values in adjacency.values_mut() {
        values.sort_unstable();
        values.dedup();
    }
    let mut found = HashMap::new();
    let mut pending = VecDeque::new();
    for seed in seeds {
        found.insert(*seed, vec![*seed]);
        pending.push_back(*seed);
    }
    while let Some(id) = pending.pop_front() {
        let path = found[&id].clone();
        if path.len() > depth {
            continue;
        }
        for next in adjacency.get(&id).into_iter().flatten() {
            if found.contains_key(next) {
                continue;
            }
            let mut extended = path.clone();
            extended.push(*next);
            found.insert(*next, extended);
            pending.push_back(*next);
        }
    }
    if incoming {
        for path in found.values_mut() {
            path.reverse();
        }
    }
    found
}
#[path = "explore_assembler.rs"]
mod assembler;
#[path = "explore_impact.rs"]
mod impact;

impl QueryEngine {
    pub(crate) fn explore_argument_details(args: &Value) -> Value {
        for (field, min, max, example) in [
            ("maxCandidates", 1, 100, 40),
            ("maxNodes", 1, 400, 160),
            ("maxDepth", 1, 4, 2),
            ("maxFiles", 1, 20, 12),
            ("maxBytes", 4096, 131072, 49152),
            ("timeoutMs", 1, 10000, 5000),
        ] {
            if args["limits"]
                .get(field)
                .is_some_and(|v| v.as_u64().is_none_or(|n| n < min || n > max))
            {
                return json!({"field":format!("limits.{field}"),"constraint":format!("integer {min}..{max}"),"example":example});
            }
        }
        if args
            .get("budgetPolicy")
            .is_some_and(|v| v.as_str().is_none_or(|p| !["degrade", "strict"].contains(&p)))
        {
            return json!({"field":"budgetPolicy","constraint":"degrade or strict","example":"strict"});
        }
        if args.get("query").is_none_or(|v| {
            v.as_str()
                .is_none_or(|q| q.trim().is_empty() || q.len() > 4096)
        }) {
            return json!({"field":"query","constraint":"nonempty string, at most 4096 UTF-8 bytes","example":"MCP tools/call dispatch"});
        }
        json!({"field":"request","constraint":"use documented mode, retrieval, repository UUID and exact target selector",
            "example":{"mode":"symbol","target":{"qualifiedName":"read_request","path":"transport.rs"}}})
    }

    pub async fn explore(&self, args: Value) -> Result<Value, String> {
        let request: Request =
            serde_json::from_value(args).map_err(|_| "INDEX_ARGUMENT_INVALID")?;
        let l = &request.limits;
        if !crate::index_operation::valid_operation_id(&request.repository_id)
            || request.query.trim().is_empty()
            || request.query.len() > 4096
            || !["area", "file", "symbol", "flow"].contains(&request.mode.as_str())
            || ![
                "auto",
                "lexical_graph",
                "vector_graph",
                "hybrid_graph",
                "graph_only",
            ]
            .contains(&request.retrieval.as_str())
            || !["allow_stale", "require_aligned"].contains(&request.freshness_policy.as_str())
            || !["degrade", "strict"].contains(&request.budget_policy.as_str())
            || !(1..=100).contains(&l.max_candidates)
            || !(1..=400).contains(&l.max_nodes)
            || !(1..=4).contains(&l.max_depth)
            || !(1..=20).contains(&l.max_files)
            || !(4096..=131072).contains(&l.max_bytes)
            || !(1..=10000).contains(&l.timeout_ms)
            || crate::domain::evidence::expected_revision(&json!({"expectedRevision": request.expected_revision})).is_err()
        {
            return Err("INDEX_ARGUMENT_INVALID".into());
        }
        let bound = std::env::var("CODEGRAPH_REPOSITORY_ID").map_err(|_| "REPOSITORY_REQUIRED")?;
        if bound != request.repository_id {
            return Err("REPOSITORY_SCOPE_CONFLICT".into());
        }
        if request.freshness_policy == "require_aligned"
            && request.provenance["freshness"] != "aligned"
        {
            return Err("INDEX_STALE".into());
        }
        if request
            .served_generation
            .as_ref()
            .is_some_and(|g| request.provenance["servedGeneration"] != *g)
        {
            return Err("INDEX_GENERATION_EXPIRED".into());
        }
        let start = Instant::now();
        let _root = std::env::var("CODEGRAPH_WORKSPACE_ROOT").map_err(|_| "INDEX_NOT_READY")?;
        let deadline = crate::ai_query::EXPLORE_DEADLINE
            .try_with(|d| *d)
            .unwrap_or(start + std::time::Duration::from_millis(l.timeout_ms));
        let start = deadline
            .checked_sub(std::time::Duration::from_millis(l.timeout_ms))
            .unwrap_or(start);
        static WORK: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
        let work = Arc::new(
            WORK.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4)))
                .clone()
                .try_acquire_owned()
                .map_err(|_| "INDEX_QUERY_BUSY")?,
        );
        let view = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.explore_view.read(),
        )
        .await
        .map_err(|_| "INDEX_QUERY_TIMEOUT")?
        .clone();
        let plan = planner::QueryPlan::new(&request.query);
        let ready = self.semantic_snapshot_ready();
        let vector_count = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.symbol_vectors.read(),
        )
        .await
        .map_err(|_| "INDEX_QUERY_TIMEOUT")?
        .len();
        let partial_vectors = self
            .completed_profile
            .try_read()
            .is_ok_and(|profile| profile.is_some())
            && vector_count > 0
            && self
                .vector_engine
                .try_read()
                .is_ok_and(|engine| engine.is_some());
        let mut omissions = Vec::new();
        if view.unverified_calls > 0 {
            omissions.push(json!({"reason":"legacy_call_evidence","count":view.unverified_calls}));
        }
        let mut diagnostics = Vec::new();
        let mut effective = request.retrieval.clone();
        if effective == "auto" {
            effective = if ready {
                "hybrid_graph"
            } else {
                diagnostics.push(json!({"code":"VECTOR_UNAVAILABLE","fallback":"lexical_graph"}));
                "lexical_graph"
            }
            .into();
        }
        if !ready && ["vector_graph", "hybrid_graph"].contains(&effective.as_str()) {
            if !partial_vectors {
                return Err("RETRIEVAL_UNAVAILABLE".into());
            }
            omissions.push(json!({"reason":"vector_coverage","count":null}));
            diagnostics.push(json!({"code":"VECTOR_PARTIAL","availableVectors":vector_count}));
        }
        let validate_elapsed = start.elapsed();
        let retrieve_start = Instant::now();
        let mut semantic = HashMap::new();
        if ["vector_graph", "hybrid_graph"].contains(&effective.as_str()) {
            // ONNX is synchronous. Keep timed-out work outside Tokio and retain
            // its permit until it actually exits, preventing an unbounded queue.
            let engine = self
                .vector_engine
                .try_read()
                .map_err(|_| "INDEX_QUERY_BUSY")?
                .clone()
                .ok_or("RETRIEVAL_UNAVAILABLE")?;
            let permit = Arc::clone(&work);
            let vector_view = Arc::clone(&view);
            let top_k = l.max_candidates;
            let vectors = Arc::clone(&self.symbol_vectors);
            let children = Arc::clone(&self.child_vectors);
            let question = request.query.clone();
            let inference = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let query = engine.embed_query(&question).map_err(|_| ())?;
                let vectors = vectors.try_read().map_err(|_| ())?;
                let children = children.try_read().map_err(|_| ())?;
                // the best of the parent and the children of the symbol
                let found = Probe::new(&query).scan(&vectors, &children, 0.1, |id| vector_view.symbols.contains_key(&id), Some(deadline));
                let best = first_k(found, top_k, |(a, sa), (b, sb)| {
                    sb.total_cmp(sa)
                        .then_with(|| vector_view.symbols[a].1.cmp(&vector_view.symbols[b].1))
                        .then_with(|| vector_view.symbols[a].2.cmp(&vector_view.symbols[b].2))
                        // overloads share path and name
                        .then_with(|| a.cmp(b))
                });
                Ok::<_, ()>(best.into_iter().collect::<HashMap<_, _>>())
            });
            match tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), inference).await
            {
                Ok(Ok(Ok(scores))) => semantic = scores,
                _ if request.retrieval == "auto" => {
                    effective = "lexical_graph".into();
                    diagnostics
                        .push(json!({"code":"VECTOR_INFERENCE_FAILED","fallback":"lexical_graph"}));
                }
                _ => return Err("RETRIEVAL_UNAVAILABLE".into()),
            }
        }
        let symbols = &view.symbols;
        let resolve = |target: &Value| -> Result<Vec<NodeId>, String> {
            let object = target.as_object().ok_or("INDEX_ARGUMENT_INVALID")?;
            if object
                .keys()
                .any(|key| !["nodeId", "qualifiedName", "path"].contains(&key.as_str()))
            {
                return Err("INDEX_ARGUMENT_INVALID".into());
            }
            let path = target.get("path").and_then(Value::as_str);
            if object.get("path").is_some_and(|value| !value.is_string())
                || path.is_some_and(|p| !safe_path(p))
            {
                return Err("INDEX_ARGUMENT_INVALID".into());
            }
            if let Some(id) = target.get("nodeId") {
                if object.len() != 1 {
                    return Err("INDEX_ARGUMENT_INVALID".into());
                }
                if request.served_generation.is_none() {
                    return Err("INDEX_GENERATION_REQUIRED".into());
                }
                let id = id.as_u64().ok_or("INDEX_ARGUMENT_INVALID")?;
                return Ok(symbols
                    .contains_key(&id)
                    .then_some(id)
                    .into_iter()
                    .collect());
            }
            let name = target
                .get("qualifiedName")
                .and_then(Value::as_str)
                .ok_or("INDEX_ARGUMENT_INVALID")?;
            if name.trim().is_empty() {
                return Err("INDEX_ARGUMENT_INVALID".into());
            }
            let mut ids: Vec<_> = symbols
                .iter()
                .filter(|(_, (symbol, p, q))| {
                    (q == name || &symbol.name == name) && path.is_none_or(|value| p == value)
                })
                .map(|(id, _)| *id)
                .collect();
            ids.sort_unstable();
            Ok(ids)
        };
        let mut pinned = Vec::new();
        let mut ambiguous = Vec::new();
        let mut flow_end = None;
        match request.mode.as_str() {
            "symbol" => {
                pinned = resolve(&request.target)?;
                if pinned.len() > 1 {
                    ambiguous = pinned.clone();
                }
            }
            "flow" => {
                if request.target.as_object().is_none_or(|m| {
                    m.len() != 2 || !m.contains_key("from") || !m.contains_key("to")
                }) {
                    return Err("INDEX_ARGUMENT_INVALID".into());
                }
                let from = resolve(&request.target["from"])?;
                let to = resolve(&request.target["to"])?;
                if from.len() > 1 || to.len() > 1 {
                    ambiguous.extend(from.clone());
                    ambiguous.extend(to.clone());
                } else if from.len() == 1 && to.len() == 1 {
                    pinned.extend(from);
                    pinned.extend(to.clone());
                    flow_end = to.first().copied();
                }
            }
            "file" => {
                let path = request
                    .target
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("INDEX_ARGUMENT_INVALID")?;
                if !safe_path(path) || request.target.as_object().is_none_or(|m| m.len() != 1) {
                    return Err("INDEX_ARGUMENT_INVALID".into());
                }
                pinned = symbols
                    .iter()
                    .filter(|(_, (_, p, _))| p == path)
                    .map(|(id, _)| *id)
                    .collect();
                pinned.sort_unstable();
            }
            _ => {
                if !request.target.is_null() {
                    return Err("INDEX_ARGUMENT_INVALID".into());
                }
            }
        }
        let mut ranked: HashMap<NodeId, (f64, Vec<Value>)> = HashMap::new();
        // exact-anchor weight and rarity per candidate
        let mut anchor_rank: HashMap<NodeId, (usize, f64)> = HashMap::new();
        if ["lexical_graph", "hybrid_graph"].contains(&effective.as_str())
            && Instant::now() < deadline
        {
            for (variant, query) in [
                ("original", request.query.as_str()),
                ("it_en_v1", plan.lexical_query.as_str()),
            ] {
                if variant != "original" && query == request.query {
                    continue;
                }
                let hits = view.text.search_scoped_top_k(
                    query,
                    l.max_candidates,
                    |id| symbols.contains_key(&id),
                    |id| format!("{}\0{}", symbols[&id].1, symbols[&id].2),
                    deadline,
                );
                for (rank, hit) in hits.into_iter().enumerate() {
                    let item = ranked.entry(hit.node_id).or_default();
                    item.0 += 1.0 / (60.0 + rank as f64 + 1.0);
                    item.1.push(json!({"retriever":"bm25","variant":variant,"rank":rank+1,"score":hit.score}));
                }
            }
        }
        if Instant::now() >= deadline {
            omissions.push(json!({"reason":"timeout","count":null}));
        }
        if request.mode == "area" && effective != "graph_only" {
            for (id, weight, rarity) in planner::exact_anchors(&plan, symbols, &view.names, l.max_candidates) {
                anchor_rank.insert(id, (weight, rarity));
                let item = ranked.entry(id).or_default();
                item.0 += weight as f64;
                item.1.push(json!({"retriever":"exact_anchor","score":weight as f64,"words":weight}));
            }
        }
        if request.mode == "area" && matches!(effective.as_str(), "hybrid_graph" | "lexical_graph")
            && Instant::now() < deadline {
            for (id, count) in planner::documentation_anchors(&plan, symbols, l.max_candidates) {
                let weight = count.min(6) - 1;
                let anchor = anchor_rank.entry(id).or_default();
                if weight > anchor.0 {
                    let item = ranked.entry(id).or_default();
                    item.0 += (weight - anchor.0) as f64;
                    anchor.0 = weight;
                    item.1.push(json!({"retriever":"documentation","words":count,"score":weight}));
                }
            }
        }
        let mut vector: Vec<_> = semantic
            .into_iter()
            .filter(|(id, _)| symbols.contains_key(id))
            .collect();
        vector.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| symbols[&a.0].1.cmp(&symbols[&b.0].1))
                .then_with(|| symbols[&a.0].2.cmp(&symbols[&b.0].2))
                .then_with(|| a.0.cmp(&b.0))
        });
        for (rank, (id, score)) in vector.into_iter().take(l.max_candidates).enumerate() {
            let item = ranked.entry(id).or_default();
            item.0 += 1.0 / (60.0 + rank as f64 + 1.0);
            item.1
                .push(json!({"retriever":"vector","rank":rank+1,"score":score}));
        }
        // use graph proximity as a bounded tie-breaker, only when
        // multiple independent retrievers agree on an existing anchor.
        if request.mode == "area" && effective == "hybrid_graph" {
            let agreed: std::collections::HashSet<_> = ranked.iter().filter_map(|(id, (_, hits))| {
                (anchor_rank.contains_key(id) && hits.iter().any(|h| h["retriever"] == "vector")).then_some(*id)
            }).collect();
            for (id, (score, hits)) in &mut ranked {
                if view.neighbors.get(id).is_some_and(|ids| ids.iter().take(128).any(|n| agreed.contains(n))) {
                    *score += 0.002;
                    hits.push(json!({"retriever":"graph_proximity","score":0.002}));
                }
            }
        }
        if request.mode == "area" && effective == "hybrid_graph" && Instant::now() < deadline {
            // Expand only from independent lexical and vector agreements. Require
            // two anchors for a new neighbor and never displace an exact anchor.
            let mut anchors: Vec<_> = ranked.iter().filter_map(|(&id, (_, hits))|
                (anchor_rank.contains_key(&id) && hits.iter().any(|h| h["retriever"] == "vector")).then_some(id)).collect();
            anchors.sort_unstable();
            let mut support = std::collections::BTreeMap::new();
            for id in anchors.into_iter().take(16) {
                let mut unique = HashSet::new();
                for &neighbor in view.neighbors.get(&id).into_iter().flatten().take(64) {
                    if unique.insert(neighbor) && symbols.contains_key(&neighbor) {
                        *support.entry(neighbor).or_insert(0usize) += 1;
                    }
                }
            }
            for (id, count) in support {
                if count < 2 || ranked.contains_key(&id) || ranked.len() >= l.max_candidates { continue; }
                ranked.insert(id, (0.001, vec![json!({"retriever":"shared_neighbor","anchors":count,"score":0.001})]));
            }
            for (id, (score, hits)) in &mut ranked {
                let (symbol, path, _) = &symbols[id];
                let adjustment = source_weight(path, symbol.location.end_line > symbol.location.line,
                    symbol.signature.as_deref().unwrap_or(""));
                if adjustment != 0.0 {
                    *score += adjustment;
                    hits.push(json!({"retriever":"source_quality","score":adjustment}));
                }
            }
        }
        let mut ranking: Vec<_> = ranked.keys().copied().collect();
        // anchor weight, then rarity, then the RRF of BM25 and vectors
        let anchor = |id: &NodeId| anchor_rank.get(id).copied().unwrap_or((0, 0.0));
        ranking.sort_by(|a, b| {
            anchor(b)
                .0
                .cmp(&anchor(a).0)
                .then_with(|| anchor(b).1.total_cmp(&anchor(a).1))
                .then_with(|| ranked[b].0.total_cmp(&ranked[a].0))
                .then_with(|| symbols[a].1.cmp(&symbols[b].1))
                .then_with(|| symbols[a].2.cmp(&symbols[b].2))
                .then_with(|| a.cmp(b))
        });
        let retrieve_elapsed = retrieve_start.elapsed();
        let select_start = Instant::now();
        let retrieved_count = ranked.len();
        let explicit = request.mode != "area";
        let mut seeds = pinned.clone();
        if !explicit {
            seeds.extend(ranking);
        }
        if !explicit && effective == "graph_only" {
            seeds = planner::graph_anchors(&plan, symbols, &view.names, l.max_candidates);
            diagnostics.push(
                json!({"code":if seeds.is_empty() {"NO_GRAPH_ANCHOR"} else {"GRAPH_QUERY_ANCHOR"}}),
            );
        }

        if !explicit {
            let mut counts = HashMap::new();
            let mut diverse = Vec::new();
            let mut deferred = Vec::new();
            let mut signatures = HashSet::new();
            for id in seeds {
                let (symbol, _, q) = &symbols[&id];
                let duplicate = effective == "hybrid_graph" && symbol.signature.as_ref().is_some_and(|sig|
                    !sig.is_empty() && !signatures.insert((q, sig)));
                let count = counts.entry(&symbols[&id].1).or_insert(0usize);
                if !duplicate && *count < 3 {
                    diverse.push(id);
                    *count += 1;
                } else {
                    deferred.push(id);
                }
            }
            diverse.extend(deferred);
            seeds = diverse;
        }
        let seed_limit = if flow_end.is_some() {
            l.max_nodes
        } else {
            l.max_candidates.min(l.max_nodes)
        };
        if flow_end.is_some() && l.max_nodes < 2 {
            diagnostics.push(json!({"code":"FLOW_NODE_LIMIT","minimumNodes":2}));
        }
        if seeds.len() > seed_limit {
            // count limits are named; "budget" is reserved for bytes.
            let reason = if flow_end.is_none() && l.max_candidates < l.max_nodes {
                "candidate_limit"
            } else {
                "node_limit"
            };
            omissions.push(json!({"reason":reason,"count":seeds.len()-seed_limit}));
            seeds.truncate(seed_limit);
        }
        let select_elapsed = select_start.elapsed();
        let expand_start = Instant::now();
        let mut selected = HashSet::new();
        let mut order = Vec::new();
        let mut queue = VecDeque::new();
        for id in &seeds {
            if selected.insert(*id) {
                order.push(*id);
                queue.push_back((*id, 0usize));
            }
        }
        let mut relations = Vec::new();
        let mut paths = Vec::new();
        let mut edge_keys = HashSet::new();
        let mut degree_penalty = HashMap::new();
        while let Some((id, depth)) = queue.pop_front() {
            if Instant::now() >= deadline {
                omissions.push(json!({"reason":"timeout","count":null}));
                break;
            }
            let mut neighbours = view.neighbors.get(&id).cloned().unwrap_or_default();

            let count = neighbours.len();
            if count > 20 {
                omissions.push(json!({"reason":"hub_cap","count":count-20}));
                neighbours.truncate(20);
            }
            for other in &neighbours {
                degree_penalty.entry(*other).or_insert_with(|| {
                    1.0 / (1.0 + (1.0 + view.neighbors.get(other).map_or(0, Vec::len) as f64).ln())
                });
            }
            neighbours.sort_by(|a, b| {
                degree_penalty[b]
                    .total_cmp(&degree_penalty[a])
                    .then_with(|| symbols[a].1.cmp(&symbols[b].1))
                    .then_with(|| symbols[a].2.cmp(&symbols[b].2))
            });
            for other in neighbours {
                if !symbols.contains_key(&other) {
                    continue;
                }
                if !selected.contains(&other) {
                    if depth >= l.max_depth {
                        omissions.push(json!({"reason":"depth","count":1}));
                        continue;
                    }
                    if selected.len() >= l.max_nodes {
                        omissions.push(json!({"reason":"node_limit","count":1}));
                        continue;
                    }
                }
                let mut resolved = false;
                for (source, target) in [(id, other), (other, id)] {
                    for edge in view.edge_values(source, target) {
                        resolved = true;
                        if !edge_keys.insert(edge["edgeId"].as_u64().unwrap()) {
                            continue;
                        }
                        relations.push(edge);
                    }
                }

                if selected.contains(&other) || !resolved {
                    continue;
                }
                if depth >= l.max_depth {
                    omissions.push(json!({"reason":"depth","count":1}));
                    continue;
                }
                if selected.len() >= l.max_nodes {
                    omissions.push(json!({"reason":"node_limit","count":1}));
                    continue;
                }
                selected.insert(other);
                order.push(other);
                queue.push_back((other, depth + 1));
            }
        }
        if let Some(end) = flow_end {
            // Keep exact call-site edges in the traversal, including parallel Calls.
            let mut flow_edges: HashMap<NodeId, Vec<&Value>> = HashMap::new();
            let mut seen_edges = HashSet::new();
            for edge in &relations {
                if edge["type"] == "Calls" && seen_edges.insert(edge["edgeId"].clone().to_string())
                {
                    flow_edges
                        .entry(edge["source"].as_u64().unwrap())
                        .or_default()
                        .push(edge);
                }
            }
            let mut pending = VecDeque::from([(vec![pinned[0]], Vec::<u64>::new())]);
            // at most 5 paths; further ones are counted and
            // declared (count unknown when the bounded queue dropped candidates).
            let mut further_paths = 0usize;
            let mut queue_dropped = false;
            while let Some((nodes, edge_ids)) = pending.pop_front() {
                if Instant::now() >= deadline {
                    omissions.push(json!({"reason":"timeout","count":null}));
                    break;
                }
                if nodes.last() == Some(&end) {
                    if paths.len() < 5 {
                        paths.push(json!({"nodeIds":nodes,"edgeIds":edge_ids,
                            "edgeTypes":vec!["Calls";edge_ids.len()],"resolutionStatus":"resolved_static","evidence":"resolved_static"}));
                    } else {
                        further_paths += 1;
                    }
                    continue;
                }
                if nodes.len() > l.max_depth {
                    continue;
                }
                for edge in flow_edges.get(nodes.last().unwrap()).into_iter().flatten() {
                    let id = edge["target"].as_u64().unwrap();
                    if !nodes.contains(&id) {
                        if pending.len() >= l.max_nodes * 20 {
                            queue_dropped = true;
                            continue;
                        }
                        let mut next = nodes.clone();
                        next.push(id);
                        let mut next_edges = edge_ids.clone();
                        next_edges.push(edge["edgeId"].as_u64().unwrap());
                        pending.push_back((next, next_edges));
                    }
                }
            }
            if further_paths > 0 || queue_dropped {
                omissions.push(json!({"reason":"path_limit","count":if queue_dropped {Value::Null} else {json!(further_paths)}}));
            }
            if paths.is_empty() {
                diagnostics.push(json!({"code":"NO_RESOLVED_PATH_WITHIN_LIMITS"}));
            }
        }
        // R2/R4: impact of the seeds from its own bounded incoming traversal.
        let impact_outcome = request.include_impact.then(|| {
            impact::traverse(&view, &seeds, l.max_depth, l.max_nodes, l.max_candidates, deadline)
        });
        let mut impact_only = HashSet::new();
        if let Some(outcome) = &impact_outcome {
            for edge in &outcome.edges {
                if edge_keys.insert(edge["edgeId"].as_u64().unwrap()) {
                    relations.push(edge.clone());
                }
            }
            for id in &outcome.nodes {
                if selected.insert(*id) {
                    order.push(*id);
                    impact_only.insert(*id);
                }
            }
            omissions.extend(outcome.omissions.iter().cloned());
        }
        let expand_elapsed = expand_start.elapsed();
        let source_start = Instant::now();
        let mut output_symbols = Vec::new();
        let mut files: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        let mut file_order = Vec::new();
        let mut tests = Vec::new();
        let (impact, impact_candidates, impact_files, impact_summary) = match impact_outcome {
            Some(outcome) => (outcome.items, outcome.candidates, outcome.files, Some(outcome.summary)),
            None => (Vec::new(), Vec::new(), Vec::new(), None),
        };
        let mut unresolved = Vec::new();
        let callers = evidence_paths(&seeds, &relations, l.max_depth, true, true);
        let dependency_paths = evidence_paths(&seeds, &relations, l.max_depth, false, false);
        let mut dependencies = Vec::new();
        for id in &order {
            let (symbol, path, qualified) = &symbols[id];
            let mut public_symbol = serde_json::to_value(symbol).unwrap();
            public_symbol["location"]["file"] = json!(path);
            output_symbols.push(json!({"nodeId":id,"repositoryId":request.repository_id,"generation":request.provenance["servedGeneration"],"qualifiedName":qualified,"symbol":public_symbol,"path":path,"degreePenalty":degree_penalty.get(id)}));
            if request.include_source && !impact_only.contains(id) {
                if !files.contains_key(path) {
                    file_order.push(path.clone());
                }
                files.entry(path.clone()).or_default().push((
                    symbol.location.line as usize,
                    symbol.location.end_line as usize,
                ));
            }
            // Outgoing unresolved calls of dependents found only by impact are not evidence
            // about the seeds; their incoming sites are diagnosed in impactCandidates.
            let own_sites = (!impact_only.contains(id)).then(|| view.sites(*id));
            if let Some(sites) = &own_sites {
                if sites.len() > 8 {
                    omissions.push(json!({"reason":"unresolved_site_cap","count":sites.len()-8}));
                }
            }
            for site in own_sites.into_iter().flatten().take(8) {
                unresolved.push(json!({"nodeId":id,"evidence":"unresolved","callSite":site}));
            }
            if !seeds.contains(id) && !impact_only.contains(id) {
                if let Some(path) = dependency_paths.get(id) {
                    dependencies.push(json!({"nodeId":id,"path":path,"evidence":"resolved_static","depth":path.len()-1}));
                }
            }
            if request.include_tests
                && (path.starts_with("tests/")
                    || path.starts_with("test_")
                    || path.contains("/tests/")
                    || path.contains("/test_")
                    || path.ends_with("_test.py")
                    || path.ends_with(".test.tsx")
                    || path.ends_with(".test.ts")
                    || path.ends_with(".spec.ts"))
            {
                let call_path = callers.get(id).filter(|p| p.len() > 1);
                let classification = match call_path {
                    Some(p) if p.len() == 2 => "direct_calls",
                    Some(_) => "indirect_calls",
                    None => "convention",
                };
                tests.push(json!({"nodeId":id,"classification":classification,"path":call_path,"rule":if call_path.is_some() {"resolved Calls path to seed"} else {"test path convention"},"runtimeCoverage":false}));
            }
        }
        let mut output_files = Vec::new();
        if files.len() > l.max_files {
            omissions.push(json!({"reason":"file_limit","count":files.len()-l.max_files}));
        }
        for path in file_order.into_iter().take(l.max_files) {
            let mut ranges = files.remove(&path).unwrap();
            if Instant::now() >= deadline {
                omissions.push(json!({"reason":"timeout","count":null}));
                break;
            }
            let source_view = Arc::clone(&view);
            let source_path = path.clone();
            let source_permit = Arc::clone(&work);
            let content_task = tokio::task::spawn_blocking(move || {
                let _permit = source_permit;
                let root = source_view.source_root.as_ref()?;
                let base = Path::new(root).canonicalize().ok()?;
                let file = base.join(&source_path).canonicalize().ok()?;
                if !file.starts_with(&base) || std::fs::metadata(&file).ok()?.len() > crate::indexer::MAX_SOURCE_BYTES {
                    return None;
                }
                let bytes = std::fs::read(file).ok()?;
                let digest = format!("{:x}", Sha256::digest(&bytes));
                (source_view.source_manifest[&source_path] == digest).then_some(bytes)
            });
            let content = match tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                content_task,
            )
            .await
            {
                Ok(Ok(content)) => content,
                _ => {
                    omissions.push(json!({"reason":"timeout","count":null}));
                    break;
                }
            };
            let Some(bytes) = content else {
                output_files.push(
                    json!({"path":path,"sourceRanges":null,"diagnostic":"SOURCE_UNAVAILABLE"}),
                );
                omissions.push(json!({"reason":"source_unavailable","count":1}));
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                omissions.push(json!({"reason":"source_unavailable","count":1}));
                continue;
            };
            let digest = format!("{:x}", Sha256::digest(&bytes));
            let lines: Vec<_> = text.lines().collect();
            let ranges_truncated = ranges
                .iter()
                .any(|(first, last)| last.saturating_sub(*first) > 39);
            if ranges_truncated {
                omissions.push(json!({"reason":"source_range","count":1}));
            }
            ranges.sort_unstable();
            let mut merged: Vec<(usize, usize)> = Vec::new();
            for (first, last) in ranges {
                if first == 0 || last < first || last > lines.len() {
                    omissions.push(json!({"reason":"source_unavailable","count":1}));
                    continue;
                }
                if let Some(previous) = merged.last_mut() {
                    if first <= previous.1 + 1 {
                        previous.1 = previous.1.max(last.min(previous.0 + 39));
                        continue;
                    }
                }
                merged.push((first, last.min(first + 39)));
            }
            if merged.len() > 8 {
                omissions.push(json!({"reason":"source_range_cap","count":merged.len()-8}));
            }
            let source_ranges: Vec<_> = merged
                .into_iter()
                .take(8)
                .map(|(first, last)| source_range(&lines, first, last, &digest, ranges_truncated))
                .collect();
            if !ranges_truncated && source_ranges.iter().any(|r| r["truncated"] == true) {
                omissions.push(json!({"reason":"source_byte_cap","count":1}));
            }
            output_files.push(json!({"path":path,"sourceRanges":source_ranges}));
        }
        if !unresolved.is_empty() {
            omissions.push(json!({"reason":"unresolved","count":unresolved.len()}));
        }
        let source_elapsed = source_start.elapsed();
        let assemble_start = Instant::now();
        let stage_stats = json!({"validate":{"elapsedMs":TIME_WIDTH},
            "retrieve":{"elapsedMs":TIME_WIDTH,"returnedCandidates":retrieved_count,"countQuality":"lower_bound"},
            "select":{"elapsedMs":TIME_WIDTH,"selectedSeeds":seeds.len(),"countQuality":"exact"},
            "expand":{"elapsedMs":TIME_WIDTH,"selectedNodes":order.len(),"returnedEdges":relations.len(),"countQuality":"exact"},
            "source":{"elapsedMs":TIME_WIDTH,"returnedFiles":output_files.len(),"countQuality":"exact"},
            "assemble":{"elapsedMs":TIME_WIDTH,"countQuality":"exact"}});
        let ambiguous_status = !ambiguous.is_empty();
        let status = if ambiguous_status {
            "ambiguous"
        } else if !omissions.is_empty() {
            "partial"
        } else if seeds.is_empty() {
            "no_results"
        } else {
            "complete"
        };
        // S8: the evidence version of the served generation, not a constant
        // of the engine (a historical evidence0 generation is not reported as evidence1).
        let served_evidence = request.provenance["resolverEvidenceVersion"]
            .as_u64()
            .unwrap_or(crate::domain::evidence::ENGINE_RESOLVER_EVIDENCE_VERSION);
        let expected = crate::domain::evidence::expected_revision(&json!({"expectedRevision": request.expected_revision}))
            .ok()
            .flatten();
        let evidence_provenance = crate::domain::evidence::explore_provenance(json!({
            "maxCandidates":l.max_candidates,"maxFiles":l.max_files,"timeoutMs":l.timeout_ms,
            "hubCap":impact::HUB_CAP,"alternatePaths":impact::ALTERNATE_PATHS}), &request.provenance, expected.as_deref());
        let mut output = json!({"schemaVersion":1,"stageStats":stage_stats,"repositoryId":request.repository_id,"provenance":request.provenance,"status":status,
            "effectiveRetrieval":effective,"queryPlanVersion":2,"rankingVersion":2,"resolverEvidenceVersion":served_evidence,"evidenceProvenance":evidence_provenance,"queryPlan":plan.description(),"capabilities":{"impactEvidence":crate::domain::evidence::IMPACT_EVIDENCE_VERSION,"lexical":true,"vectors":ready||partial_vectors,"vectorCoverage":if ready {"complete"} else if partial_vectors {"partial"} else {"unavailable"},"graph":true,"source":"immutable_snapshot","lexicalFields":["name","docstring","comments"]},
            "seeds":seeds.iter().map(|id|json!({"nodeId":id,"pinned":pinned.contains(id),"contributions":ranked.get(id).map(|v|v.1.clone()).unwrap_or_default()})).collect::<Vec<_>>(),
            "symbols":output_symbols,"files":output_files,"relations":relations,"paths":paths,"dependencies":dependencies,"impact":impact,"tests":tests,
            "ambiguities":ambiguous.into_iter().take(l.max_candidates).map(|id|json!({"nodeId":id,"qualifiedName":symbols[&id].2,"path":symbols[&id].1})).collect::<Vec<_>>(),
            "unresolvedCallSites":unresolved,"omissions":omissions,"diagnostics":diagnostics,"budget":{"maxBytes":l.max_bytes,"bytesUsed":0,"elapsedMs":TIME_WIDTH,"maxDepth":l.max_depth,"maxNodes":l.max_nodes}});
        if let Some(summary) = impact_summary {
            output["impactSummary"] = summary;
            output["impactCandidates"] = json!(impact_candidates);
            output["impactFiles"] = json!(impact_files);
        }
        let observed = output["provenance"]["observedAt"].clone();
        if observed.is_number() {
            output["provenance"]["observedAt"] = json!(MOMENT_WIDTH);
        }
        assembler::budget_with_policy(&mut output, l.max_bytes, request.budget_policy == "strict");
        if observed.is_number() {
            output["provenance"]["observedAt"] = observed;
        }
        for (stage, elapsed) in [
            ("validate", validate_elapsed), ("retrieve", retrieve_elapsed), ("select", select_elapsed),
            ("expand", expand_elapsed), ("source", source_elapsed), ("assemble", assemble_start.elapsed()),
        ] {
            output["stageStats"][stage]["elapsedMs"] = json!(elapsed.as_millis());
        }
        output["stageStats"]["assemble"]["returnedSymbols"] =
            json!(output["symbols"].as_array().unwrap().len());
        output["budget"]["elapsedMs"] = json!(start.elapsed().as_millis());
        assembler::finalize_bytes(&mut output);
        if wrapped_bytes(&output) > l.max_bytes {
            return Err("INDEX_ARGUMENT_INVALID".into());
        }
        Ok(output)
    }
}



fn source_weight(path: &str, multiline: bool, signature: &str) -> f64 {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    if path.split('/').any(|p| matches!(p, "vendor" | "node_modules" | "third_party" | "generated" | "external"))
        || path.ends_with(".g.cs") || path.ends_with(".pb.cc") || path.ends_with(".generated.ts") {
        -0.003
    } else if signature.trim_end().ends_with(';') || path.ends_with(".d.ts") {
        -0.001
    } else if multiline || signature.contains('{') {
        0.001
    } else { 0.0 }
}

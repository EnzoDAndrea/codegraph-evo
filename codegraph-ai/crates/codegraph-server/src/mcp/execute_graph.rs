// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the graph traversal and dependency tools of the MCP server.
use super::*;

impl McpServer {
    pub(super) async fn tool_get_callers(&self, args: Value) -> Result<Value, String> {
        let uri = args.get("uri").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_u64()).map(|v| v as u32);
        let node_id = args
            .get("nodeId")
            .or_else(|| args.get("node_id"))
            .and_then(|v| v.as_str());
        let depth = args
            .get("depth")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(1);

        // Use fallback for uri+line, exact match for node_id
        let (start_node, used_fallback) = if let Some(id_str) = node_id {
            (parse_node_id(id_str), false)
        } else if let (Some(u), Some(l)) = (uri, line) {
            match self.find_nearest_node_with_fallback(u, l).await {
                Some((id, fallback)) => (Some(id), fallback),
                None => (None, false),
            }
        } else {
            (None, false)
        };

        if let Some(start) = start_node {
            let result = crate::domain::callers::get_callers(
                &self.backend.graph,
                &self.backend.query_engine,
                start,
                depth,
                used_fallback,
                line,
            )
            .await;
            Ok(bounded_sites(serde_json::to_value(&result).unwrap_or_default(), &args))
        } else {
            Ok(serde_json::json!({
                "callers": [], "status": "target_not_found", "complete": false, "unresolved_count": 0, "truncated": false, "diagnostics": ["Target not found"],
                "message": "Could not find starting node. Provide either nodeId or uri+line."
            }))
        }
    }

    pub(super) async fn tool_get_callees(&self, args: Value) -> Result<Value, String> {
        let uri = args.get("uri").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_u64()).map(|v| v as u32);
        let node_id = args
            .get("nodeId")
            .or_else(|| args.get("node_id"))
            .and_then(|v| v.as_str());
        let depth = args
            .get("depth")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(1);

        // Use fallback for uri+line, exact match for node_id
        let (start_node, used_fallback) = if let Some(id_str) = node_id {
            (parse_node_id(id_str), false)
        } else if let (Some(u), Some(l)) = (uri, line) {
            match self.find_nearest_node_with_fallback(u, l).await {
                Some((id, fallback)) => (Some(id), fallback),
                None => (None, false),
            }
        } else {
            (None, false)
        };

        if let Some(start) = start_node {
            // a window on the open sites
            let unresolved_offset = args.get("unresolvedOffset").and_then(|v| v.as_u64()).map(|v| v as usize);
            let result = crate::domain::callers::get_callees_window(
                &self.backend.graph,
                &self.backend.query_engine,
                start,
                depth,
                used_fallback,
                line,
                unresolved_offset,
            )
            .await;
            Ok(bounded_sites(serde_json::to_value(&result).unwrap_or_default(), &args))
        } else {
            Ok(serde_json::json!({
                "callees": [], "status": "target_not_found", "complete": false, "unresolved_count": 0, "truncated": false, "diagnostics": ["Target not found"],
                "message": "Could not find starting node. Provide either nodeId or uri+line."
            }))
        }
    }

    pub(super) async fn tool_traverse_graph(&self, args: Value) -> Result<Value, String> {
        let uri = args.get("uri").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_u64()).map(|v| v as u32);
        let node_id = args
            .get("startNodeId")
            .or_else(|| args.get("nodeId"))
            .or_else(|| args.get("node_id"))
            .and_then(|v| v.as_str());
        let direction_str = args
            .get("direction")
            .and_then(|v| v.as_str())
            .unwrap_or("outgoing");
        let max_depth = args
            .get("maxDepth")
            .or_else(|| args.get("max_depth"))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(3);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(100);

        // Use fallback for uri+line, exact match for node_id
        let (start_node, used_fallback) = if let Some(id_str) = node_id {
            (parse_node_id(id_str), false)
        } else if let (Some(u), Some(l)) = (uri, line) {
            match self.find_nearest_node_with_fallback(u, l).await {
                Some((id, fallback)) => (Some(id), fallback),
                None => (None, false),
            }
        } else {
            (None, false)
        };

        // Parse edgeTypes filter
        let edge_types: Vec<String> = args
            .get("edgeTypes")
            .or_else(|| args.get("edge_types"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        // Parse nodeTypes filter
        let node_types: Vec<crate::ai_query::SymbolType> = args
            .get("nodeTypes")
            .or_else(|| args.get("node_types"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .filter_map(Self::parse_symbol_type)
                    .collect()
            })
            .unwrap_or_default();

        let summary = args
            .get("summary")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if let Some(start) = start_node {
            let direction = match direction_str {
                "incoming" => crate::ai_query::TraversalDirection::Incoming,
                "both" => crate::ai_query::TraversalDirection::Both,
                _ => crate::ai_query::TraversalDirection::Outgoing,
            };

            let filter = crate::ai_query::TraversalFilter {
                symbol_types: node_types,
                edge_types,
                max_nodes: limit,
            };

            let result = self
                .backend
                .query_engine
                .traverse_graph(start, direction, max_depth, &filter)
                .await;

            if summary {
                let node_count = result.len();
                let edge_types_seen: Vec<String> = result
                    .iter()
                    .filter(|n| !n.edge_type.is_empty())
                    .map(|n| n.edge_type.clone())
                    .collect::<std::collections::HashSet<_>>()
                    .into_iter()
                    .collect();
                Ok(serde_json::json!({
                    "summary": {
                        "node_count": node_count,
                        "max_depth": max_depth,
                        "direction": direction_str,
                        "edge_types_seen": edge_types_seen,
                    }
                }))
            } else {
                // Add fallback metadata if used
                let mut response =
                    serde_json::to_value(result).map_err(|e| e.to_string())?;
                if used_fallback {
                    if let Some(obj) = response.as_object_mut() {
                        let symbol_name = {
                            let graph = self.backend.graph.read().await;
                            graph
                                .get_node(start)
                                .ok()
                                .and_then(|n| {
                                    n.properties.get_string("name").map(|s| s.to_string())
                                })
                                .unwrap_or_default()
                        };
                        obj.insert("used_fallback".to_string(), serde_json::json!(true));
                        obj.insert(
                            "fallback_message".to_string(),
                            serde_json::json!(format!(
                                "No symbol at line {}. Using nearest symbol '{}' instead.",
                                line.unwrap_or(0),
                                symbol_name
                            )),
                        );
                    }
                }
                Ok(response)
            }
        } else {
            Ok(serde_json::json!({
                "nodes": [],
                "edges": [],
                "message": "Could not find starting node. Provide either startNodeId or uri+line."
            }))
        }
    }

    pub(super) async fn tool_get_symbol_info(&self, args: Value) -> Result<Value, String> {
        let uri = args.get("uri").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_u64()).map(|v| v as u32);
        let node_id = args
            .get("nodeId")
            .or_else(|| args.get("node_id"))
            .and_then(|v| v.as_str());
        let include_refs = args
            .get("includeReferences")
            .or_else(|| args.get("include_references"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // Use fallback for uri+line, exact match for node_id
        let (target_node, used_fallback) = if let Some(id_str) = node_id {
            (parse_node_id(id_str), false)
        } else if let (Some(u), Some(l)) = (uri, line) {
            match self.find_nearest_node_with_fallback(u, l).await {
                Some((id, fallback)) => (Some(id), fallback),
                None => (None, false),
            }
        } else {
            (None, false)
        };

        if let Some(node_id) = target_node {
            match crate::domain::symbol_info::get_symbol_info(
                &self.backend.graph,
                &self.backend.query_engine,
                node_id,
                include_refs,
                used_fallback,
                line,
            )
            .await
            {
                Some(response) => Ok(serde_json::to_value(&response).unwrap_or_default()),
                None => Ok(serde_json::json!({
                    "error": "Symbol not found"
                })),
            }
        } else {
            Ok(serde_json::json!({
                "error": "Could not find symbol. Provide either nodeId or uri+line."
            }))
        }
    }

    pub(super) async fn tool_get_detailed_symbol(&self, args: Value) -> Result<Value, String> {
        let uri = args.get("uri").and_then(|v| v.as_str());
        let line = args.get("line").and_then(|v| v.as_u64()).map(|v| v as u32);
        let node_id = args
            .get("nodeId")
            .or_else(|| args.get("node_id"))
            .and_then(|v| v.as_str());
        let include_source = args
            .get("includeSource")
            .or_else(|| args.get("include_source"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let include_callers = args
            .get("includeCallers")
            .or_else(|| args.get("include_callers"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let include_callees = args
            .get("includeCallees")
            .or_else(|| args.get("include_callees"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        // Use fallback for uri+line, exact match for node_id
        let (target_node, used_fallback) = if let Some(id_str) = node_id {
            (parse_node_id(id_str), false)
        } else if let (Some(u), Some(l)) = (uri, line) {
            match self.find_nearest_node_with_fallback(u, l).await {
                Some((id, fallback)) => (Some(id), fallback),
                None => (None, false),
            }
        } else {
            (None, false)
        };

        if let Some(node_id) = target_node {
            let result = crate::domain::symbol_info::get_detailed_symbol(
                &self.backend.graph,
                &self.backend.query_engine,
                node_id,
                include_source,
                include_callers,
                include_callees,
                used_fallback,
                line,
            )
            .await;
            Ok(serde_json::to_value(&result).unwrap_or_default())
        } else {
            Ok(serde_json::json!({
                "error": "Could not find symbol. Provide either nodeId or uri+line."
            }))
        }
    }

    pub(super) async fn tool_get_dependency_graph(&self, args: Value) -> Result<Value, String> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'uri' parameter")?;
        let depth = args
            .get("depth")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(3);
        let direction = args
            .get("direction")
            .and_then(|v| v.as_str())
            .unwrap_or("both");
        let _include_external = args
            .get("includeExternal")
            .or_else(|| args.get("include_external"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let summary = args
            .get("summary")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let typed_result = {
            let url = tower_lsp::lsp_types::Url::parse(uri)
                .map_err(|_| "Invalid URI".to_string())?;
            let path = url
                .to_file_path()
                .map_err(|_| "Invalid file path".to_string())?;
            let path_str = path.to_string_lossy().to_string();
            let graph = self.backend.graph.read().await;
            crate::domain::dependency_graph::get_dependency_graph(
                &graph, &path_str, depth, direction,
            )
        };

        if summary {
            let node_count = typed_result.nodes.len();
            let edge_count = typed_result.edges.len();
            Ok(serde_json::json!({
                "summary": {
                    "node_count": node_count,
                    "edge_count": edge_count,
                    "depth": depth,
                    "direction": direction,
                }
            }))
        } else {
            Ok(serde_json::to_value(&typed_result).unwrap_or_default())
        }
    }

    pub(super) async fn tool_get_call_graph(&self, args: Value) -> Result<Value, String> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'uri' parameter")?;
        let line = args
            .get("line")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(0);
        let depth = args
            .get("depth")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(3);
        let direction = args
            .get("direction")
            .and_then(|v| v.as_str())
            .unwrap_or("both");
        let summary = args
            .get("summary")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let (start_node, used_fallback) =
            match self.find_nearest_node_with_fallback(uri, line).await {
                Some((id, fallback)) => (Some(id), fallback),
                None => (None, false),
            };

        let result = match start_node {
            Some(start) => {
                let mut typed = crate::domain::call_graph::get_call_graph(
                    &self.backend.graph,
                    &self.backend.query_engine,
                    start,
                    depth,
                    direction,
                    used_fallback,
                    Some(line),
                )
                .await;
                let offset = args.get("candidateOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let limit = args.get("candidateLimit").and_then(|v| v.as_u64()).unwrap_or(100).min(1000) as usize;
                let mut counts = std::collections::BTreeMap::new();
                for site in &typed.candidate_sites {
                    *counts.entry(site["resolutionStatus"].as_str().unwrap_or("ambiguous").to_owned()).or_insert(0usize) += 1;
                }
                let groups = crate::domain::candidate::groups(&typed.candidate_sites);
                typed.candidate_sites = typed.candidate_sites.into_iter().skip(offset).take(limit).collect();
                let mut result = serde_json::to_value(&typed).unwrap_or_default();
                result["candidate_groups"] = groups;
                result["candidate_offset"] = offset.into();
                result["candidate_returned"] = typed.candidate_sites.len().into();
                result["candidate_has_more"] = (offset.saturating_add(typed.candidate_sites.len()) < typed.candidate_count).into();
                result["candidate_breakdown"] = serde_json::json!(counts);
                result
            }
            None => serde_json::json!({
                "status": "target_not_found",
                "complete": false,
                "unresolved_count": 0,
                "candidate_count": 0,
                "candidate_offset": 0,
                "candidate_returned": 0,
                "candidate_has_more": false,
                "candidate_breakdown": {},
                "candidate_groups": {"groups": [], "other": 0},
                "external_excluded": 0,
                "candidate_sites": [],
                "unresolved_call_sites": [],
                "truncated": false,
                "diagnostics": ["Target symbol was not found at the requested location"],
                "nodes": [],
                "edges": [],
                "message": "Could not find symbol at location"
            }),
        };

        if summary {
            // Count callers/callees from nodes array (each has a "direction" field)
            let nodes = result.get("nodes").and_then(|v| v.as_array());
            let caller_count = nodes
                .map(|a| {
                    a.iter()
                        .filter(|n| {
                            n.get("direction").and_then(|d| d.as_str()) == Some("caller")
                        })
                        .count()
                })
                .unwrap_or(0);
            let callee_count = nodes
                .map(|a| {
                    a.iter()
                        .filter(|n| {
                            n.get("direction").and_then(|d| d.as_str()) == Some("callee")
                        })
                        .count()
                })
                .unwrap_or(0);
            let symbol = result
                .get("root_node")
                .or_else(|| result.get("symbol_name"))
                .cloned()
                .unwrap_or(serde_json::json!(null));
            Ok(serde_json::json!({
                "symbol": symbol,
                "status": result.get("status"),
                "complete": result.get("complete"),
                "unresolved_count": result.get("unresolved_count"),
                "candidate_count": result.get("candidate_count"),
                "candidate_offset": result.get("candidate_offset"),
                "candidate_returned": result.get("candidate_returned"),
                "candidate_has_more": result.get("candidate_has_more"),
                "candidate_breakdown": result.get("candidate_breakdown"),
                "external_excluded": result.get("external_excluded"),
                "candidate_sites": result.get("candidate_sites"),
                "unresolved_call_sites": result.get("unresolved_call_sites"),
                "truncated": result.get("truncated"),
                "diagnostics": result.get("diagnostics"),
                "summary": {
                    "caller_count": caller_count,
                    "callee_count": callee_count,
                    "depth": depth,
                    "direction": direction,
                }
            }))
        } else {
            Ok(result)
        }
    }

    pub(super) async fn tool_analyze_impact(&self, args: Value) -> Result<Value, String> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'uri' parameter")?;
        let line = args
            .get("line")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(0);
        let change_type = args
            .get("changeType")
            .or_else(|| args.get("change_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("modify");
        let summary = args
            .get("summary")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let (start_node, used_fallback) =
            match self.find_nearest_node_with_fallback(uri, line).await {
                Some((id, fallback)) => (Some(id), fallback),
                None => (None, false),
            };

        // window of unresolved_candidates (offset, limit ≤ 500)
        let options = crate::domain::impact::ImpactOptions {
            candidate_offset: args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            candidate_limit: args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map_or(crate::domain::impact::MAX_CANDIDATES, |v| v as usize)
                .min(crate::domain::impact::MAX_CANDIDATE_PAGE),
            // window of unverifiedImpacted, version 1 placement on request
            unverified_offset: args.get("unverifiedOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            unverified_limit: args
                .get("unverifiedLimit")
                .and_then(|v| v.as_u64())
                .map_or(crate::domain::impact::MAX_UNVERIFIED, |v| v as usize)
                .min(crate::domain::impact::MAX_UNVERIFIED),
            heuristic_in_impacted: args.get("heuristicInImpacted").and_then(|v| v.as_bool()).unwrap_or(false),
        };
        let result = match start_node {
            Some(start) => {
                let typed = crate::domain::impact::analyze_impact_with(
                    &self.backend.graph,
                    &self.backend.query_engine,
                    start,
                    change_type,
                    used_fallback,
                    Some(line),
                    Some(&self.backend.project_slug),
                    options,
                )
                .await;
                serde_json::to_value(&typed).unwrap_or_default()
            }
            None => serde_json::json!({
                "impacted": [],
                "risk_level": "unknown",
                "message": "Could not find symbol at location"
            }),
        };

        if summary {
            let total_impacted = result
                .get("total_impacted")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let direct_impacted = result
                .get("direct_impacted")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let risk_level = result
                .get("risk_level")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let symbol_name = result
                .get("symbol_name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let symbol_id = result
                .get("symbol_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            Ok(serde_json::json!({
                "symbol": symbol_name,
                "symbol_id": symbol_id,
                "summary": {
                    "total_impacted": total_impacted,
                    "direct_impacted": direct_impacted,
                    "risk_level": risk_level,
                    "change_type": change_type,
                }
            }))
        } else {
            Ok(result)
        }
    }

    pub(super) async fn tool_find_circular_deps(&self, args: Value) -> Result<Value, String> {
        let max_cycle_length = args
            .get("max_cycle_length")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(10);
        let compact = args
            .get("compact")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let graph = self.backend.graph.read().await;
        let result =
            crate::domain::circular_deps::find_circular_deps(&graph, max_cycle_length);

        if compact {
            Ok(serde_json::json!({
                "has_circular_deps": result.has_circular_deps,
                "total_cycles": result.total_cycles,
            }))
        } else {
            Ok(serde_json::to_value(&result).map_err(|e| e.to_string())?)
        }
    }

    pub(super) async fn tool_find_implementors(&self, args: Value) -> Result<Value, String> {
        let struct_type = args.get("structType").and_then(|v| v.as_str());
        let field_name = args.get("fieldName").and_then(|v| v.as_str());
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;

        let results = self
            .backend
            .query_engine
            .find_implementors(struct_type, field_name)
            .await;

        let total = results.len();
        let truncated = results.into_iter().take(limit).collect::<Vec<_>>();

        Ok(serde_json::json!({
            "implementors": truncated,
            "total": total,
            "filters": {
                "struct_type": struct_type,
                "field_name": field_name,
            }
        }))
    }

    pub(super) async fn tool_get_module_summary(&self, args: Value) -> Result<Value, String> {
        let directory = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'path' parameter")?;
        let top_n = args
            .get("top_n")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(5);

        let graph = self.backend.graph.read().await;
        let result =
            crate::domain::module_summary::get_module_summary(&graph, directory, top_n);

        Ok(serde_json::to_value(result).map_err(|e| e.to_string())?)
    }

    pub(super) async fn tool_find_dead_imports(&self, args: Value) -> Result<Value, String> {
        let file_path: Option<String> = args
            .get("uri")
            .and_then(|v| v.as_str())
            .and_then(|uri| tower_lsp::lsp_types::Url::parse(uri).ok())
            .and_then(|url| url.to_file_path().ok())
            .map(|p| p.to_string_lossy().to_string());
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;

        let typed_result = {
            let graph = self.backend.graph.read().await;
            crate::domain::dead_imports::find_dead_imports(&graph, file_path.as_deref())
        };

        let dead_count = typed_result.dead_count;
        let total_imports = typed_result.total_imports;
        let unresolved_count = typed_result.unresolved_imports.len();
        let dead_imports: Vec<_> =
            typed_result.dead_imports.into_iter().take(limit).collect();

        Ok(serde_json::json!({
            "dead_imports": dead_imports,
            "unresolved_imports": typed_result.unresolved_imports,
            "total_imports": total_imports,
            "dead_count": dead_count,
            "unresolved_count": unresolved_count,
            "scanned_file": file_path,
        }))
    }
}

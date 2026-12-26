// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the search tools of the MCP server.
use super::*;

impl McpServer {
    pub(super) async fn tool_explore(&self, args: Value) -> Result<Value, String> {
        self.backend.query_engine.explore(args).await
    }

    pub(super) async fn tool_search_text(&self, args: Value) -> Result<Value, String> {
        // the served generation's immutable snapshot only
        let root = std::env::var("CODEGRAPH_SOURCE_SNAPSHOT_ROOT").ok();
        let args = args.clone();
        tokio::task::spawn_blocking(move || {
            crate::domain::text_search::search_text(&args, root.as_deref().map(std::path::Path::new))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(str::to_owned)
    }

    pub(super) async fn tool_symbol_search(&self, args: Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'query' parameter")?;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(20);
        let compact = args
            .get("compact")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // Parse symbolType filter
        let symbol_types: Vec<crate::ai_query::SymbolType> = args
            .get("symbolType")
            .or_else(|| args.get("symbol_type"))
            .and_then(|v| {
                // Accept either a single string or "any"
                v.as_str().and_then(|s| {
                    if s == "any" {
                        None
                    } else {
                        Self::parse_symbol_type(s).map(|st| vec![st])
                    }
                })
            })
            .unwrap_or_default();

        let include_private = args
            .get("includePrivate")
            .or_else(|| args.get("include_private"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let filters = crate::domain::scope::Filters::parse(&args)?;
        let scope_description = filters.active().then(|| filters.describe());
        let options = crate::ai_query::SearchOptions::new()
            .with_limit(limit)
            .with_compact(compact)
            .with_symbol_types(symbol_types)
            .with_include_private(include_private)
            .with_filters(filters);
        let mut result = self
            .backend
            .query_engine
            .symbol_search(query, &options)
            .await;

        // Deduplicate by node_id
        let mut seen = std::collections::HashSet::new();
        result.results.retain(|m| seen.insert(m.node_id));
        let semantic = result.embedding_status.is_none()
            && self.backend.query_engine.are_embeddings_ready();
        let mut value = serde_json::to_value(result).map_err(|e| e.to_string())?;
        // exact vs fuzzy per result, and the declared search perimeter.
        let mut exact = 0usize;
        for item in value["results"].as_array_mut().into_iter().flatten() {
            let kind = crate::domain::evidence::match_kind(
                query,
                item["symbol"]["name"].as_str().unwrap_or(""),
                item["identity"]["qualifiedName"].as_str(),
                item["match_reason"].as_str().unwrap_or(""),
            );
            exact += usize::from(kind.starts_with("exact"));
            item["matchKind"] = serde_json::json!(kind);
        }
        value["exactMatches"] = serde_json::json!(exact);
        value["rankingVersion"] = serde_json::json!(crate::domain::evidence::SYMBOL_RANKING_VERSION);
        value["searchScope"] = crate::domain::evidence::symbol_search_scope(semantic);
        if let Some(scope) = scope_description {
            value["searchScope"]["filters"] = scope;
        }
        Ok(value)
    }

    pub(super) async fn tool_find_entry_points(&self, args: Value) -> Result<Value, String> {
        let entry_type = args
            .get("entryType")
            .or_else(|| args.get("entry_type"))
            .and_then(|v| v.as_str());

        let entry_types = match entry_type {
            Some("http") | Some("http_handler") | Some("HttpHandler") => {
                vec![crate::ai_query::EntryType::HttpHandler]
            }
            Some("cli") | Some("cli_command") | Some("CliCommand") => {
                vec![crate::ai_query::EntryType::CliCommand]
            }
            Some("public") | Some("public_api") | Some("PublicApi") => {
                vec![crate::ai_query::EntryType::PublicApi]
            }
            Some("event") | Some("event_handler") | Some("EventHandler") => {
                vec![crate::ai_query::EntryType::EventHandler]
            }
            Some("test") | Some("TestEntry") => vec![crate::ai_query::EntryType::TestEntry],
            Some("main") | Some("Main") => vec![crate::ai_query::EntryType::Main],
            Some("all") => vec![
                crate::ai_query::EntryType::HttpHandler,
                crate::ai_query::EntryType::CliCommand,
                crate::ai_query::EntryType::PublicApi,
                crate::ai_query::EntryType::Main,
                crate::ai_query::EntryType::EventHandler,
                crate::ai_query::EntryType::TestEntry,
            ],
            // Default: architectural entry points only (no tests/public API noise)
            None => vec![
                crate::ai_query::EntryType::HttpHandler,
                crate::ai_query::EntryType::CliCommand,
                crate::ai_query::EntryType::Main,
                crate::ai_query::EntryType::EventHandler,
            ],
            _ => vec![
                crate::ai_query::EntryType::HttpHandler,
                crate::ai_query::EntryType::CliCommand,
                crate::ai_query::EntryType::PublicApi,
                crate::ai_query::EntryType::Main,
            ],
        };

        let compact = args
            .get("compact")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(50);

        let result = self
            .backend
            .query_engine
            .find_entry_points_opts(&entry_types, compact, Some(limit))
            .await;

        // Deduplicate by node_id
        let mut seen = std::collections::HashSet::new();
        let deduped: Vec<_> = result
            .into_iter()
            .filter(|e| seen.insert(e.node_id))
            .collect();

        Ok(serde_json::to_value(deduped).map_err(|e| e.to_string())?)
    }

    pub(super) async fn tool_find_hot_paths(&self, args: Value) -> Result<Value, String> {
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(20);

        let result = {
            let graph = self.backend.graph.read().await;
            crate::domain::hot_paths::find_hot_paths(&graph, limit)
        };

        Ok(serde_json::to_value(&result).map_err(|e| e.to_string())?)
    }

    pub(super) async fn tool_find_by_annotation(&self, args: Value) -> Result<Value, String> {
        let annotation = args.get("annotation").and_then(|v| v.as_str()).filter(|a| !a.trim().trim_start_matches('@').is_empty())
            .ok_or("Missing 'annotation' parameter")?;
        let contains = args.get("matchMode").and_then(|v| v.as_str()) == Some("contains");
        let limit = args.get("limit").and_then(|v| v.as_u64()).map(|v| v.clamp(1, 1000) as usize).unwrap_or(50);
        Ok(self.backend.query_engine.find_by_annotation(annotation, contains, limit).await)
    }

    pub(super) async fn tool_find_by_imports(&self, args: Value) -> Result<Value, String> {
        let module_name = args
            .get("moduleName")
            .or_else(|| args.get("module_name"))
            .and_then(|v| v.as_str());
        let libraries = args
            .get("libraries")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let match_mode_str = args
            .get("matchMode")
            .or_else(|| args.get("match_mode"))
            .and_then(|v| v.as_str())
            .unwrap_or("contains");
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(50);

        // Determine which library to search for
        let library = if let Some(name) = module_name {
            name.to_string()
        } else if let Some(first) = libraries.first() {
            first.clone()
        } else {
            return Err("Missing 'moduleName' or 'libraries' parameter".to_string());
        };

        let match_mode = match match_mode_str {
            "exact" => crate::ai_query::ImportMatchMode::Exact,
            "prefix" => crate::ai_query::ImportMatchMode::Prefix,
            _ => crate::ai_query::ImportMatchMode::Fuzzy,
        };

        let options = crate::ai_query::ImportSearchOptions {
            match_mode,
            ..Default::default()
        };

        let result = self
            .backend
            .query_engine
            .find_by_imports(&library, &options)
            .await;

        // Deduplicate by node_id and apply limit
        let mut seen = std::collections::HashSet::new();
        let deduped: Vec<_> = result
            .into_iter()
            .filter(|m| seen.insert(m.node_id))
            .take(limit)
            .collect();

        Ok(serde_json::to_value(deduped).map_err(|e| e.to_string())?)
    }

    pub(super) async fn tool_find_by_signature(&self, args: Value) -> Result<Value, String> {
        let name_pattern = args
            .get("namePattern")
            .or_else(|| args.get("name_pattern"))
            .and_then(|v| v.as_str())
            .map(String::from);
        let return_type = args
            .get("returnType")
            .or_else(|| args.get("return_type"))
            .and_then(|v| v.as_str())
            .map(String::from);
        let exact_param_count = args
            .get("paramCount")
            .or_else(|| args.get("param_count"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let min_params = args
            .get("minParams")
            .or_else(|| args.get("min_params"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let max_params = args
            .get("maxParams")
            .or_else(|| args.get("max_params"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let modifiers = args
            .get("modifiers")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);

        // param_count is Option<(min, max)>
        let param_count = if let Some(exact) = exact_param_count {
            Some((exact, exact))
        } else if min_params.is_some() || max_params.is_some() {
            Some((min_params.unwrap_or(0), max_params.unwrap_or(usize::MAX)))
        } else {
            None
        };

        let pattern = crate::ai_query::SignaturePattern {
            name_pattern,
            return_type,
            param_count,
            modifiers,
        };

        let result = self
            .backend
            .query_engine
            .find_by_signature(&pattern, limit)
            .await;

        // Deduplicate by node_id
        let mut seen = std::collections::HashSet::new();
        let deduped: Vec<_> = result
            .into_iter()
            .filter(|m| seen.insert(m.node_id))
            .collect();

        Ok(serde_json::to_value(deduped).map_err(|e| e.to_string())?)
    }

    pub(super) async fn tool_search_by_pattern(&self, args: Value) -> Result<Value, String> {
        let pattern = match args.get("pattern").and_then(|v| v.as_str()) {
            Some(p) => p.to_string(),
            None => {
                return Ok(serde_json::json!({
                    "error": "Missing required argument: pattern"
                }))
            }
        };

        let scope = args.get("scope").and_then(|v| v.as_str()).map(String::from);

        let node_type = args
            .get("node_type")
            .and_then(|v| v.as_str())
            .map(String::from);

        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(50);

        let filters = crate::domain::scope::Filters::parse(&args)?;
        let result = {
            let graph = self.backend.graph.read().await;
            crate::domain::pattern_search::search_by_pattern_filtered(
                &graph,
                &pattern,
                scope.as_deref(),
                node_type.as_deref(),
                limit,
                &filters,
            )
        };

        let mut value = serde_json::to_value(&result).map_err(|e| e.to_string())?;
        if filters.active() {
            value["coverage"]["filters"] = filters.describe();
        }
        Ok(value)
    }

    pub(super) async fn tool_search_by_error(&self, args: Value) -> Result<Value, String> {
        let error_type = args
            .get("error_type")
            .or_else(|| args.get("errorType"))
            .and_then(|v| v.as_str())
            .map(String::from);
        let mode = args
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("any")
            .to_string();
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(50);

        let result = {
            let graph = self.backend.graph.read().await;
            crate::domain::error_search::search_by_error(
                &graph,
                error_type.as_deref(),
                &mode,
                limit,
            )
        };

        Ok(serde_json::to_value(&result).map_err(|e| e.to_string())?)
    }
}

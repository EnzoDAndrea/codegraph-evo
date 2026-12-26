// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the index administration tools of the MCP server.
use super::*;

impl McpServer {
    pub(super) async fn tool_get_index_operation(&self, args: Value) -> Result<Value, String> {
        let operation_id = args.get("operationId").and_then(Value::as_str).ok_or("INDEX_ARGUMENT_INVALID")?;
        let guard = self.backend.workspace_folders.first()
            .map(|root| crate::index_operation::try_publish_lock(root));
        let available = match guard.as_ref() {
            Some(Ok(_)) => Some(true),
            Some(Err("INDEX_BUSY")) => Some(false),
            _ => None,
        };
        let journal = IndexOperationJournal::load(&self.backend.project_slug, operation_id)?;
        match journal {
            Some(journal) => {
                let alive = journal.owner_alive();
                let mut value = serde_json::to_value(journal).map_err(|_| "INDEX_JOURNAL_INVALID")?;
                value["ownerAlive"] = serde_json::json!(alive);
                value["guardAvailable"] = serde_json::json!(available);
                Ok(value)
            }
            None => Ok(
                serde_json::json!({"operationId": operation_id, "status": "not_found",
                "ownerAlive": false, "guardAvailable": available}),
            ),
        }
    }

    pub(super) async fn tool_get_index_status(&self) -> Result<Value, String> {
        let state = self.backend.index_state.lock().await;
        let mut value = state.provenance(&self.backend.workspace_folders);
        value["resolverEvidenceVersion"] = serde_json::json!(1);
        value["semanticReady"] = serde_json::json!(self.backend.graph_only || self.backend.query_engine.semantic_snapshot_ready());
        value["embeddingProfile"] = serde_json::json!(self.backend.query_engine.snapshot_embedding_profile().await);
        if std::env::var("CODEGRAPH_QUERY_READER").as_deref() == Ok("true") {
            // the live state, never a value cached at load
            let semantic = self.backend.semantic_state.lock().map(|state| state.clone()).unwrap_or_default();
            for (key, field) in semantic.status_fields() { value[key] = field; }
            if self.backend.graph_only { value["semanticReason"] = Value::Null; }
        }
        if std::env::var("CODEGRAPH_MANAGED_INDEX").as_deref() == Ok("true") {
            let ack = IndexOperationJournal::latest_ack(&self.backend.project_slug).ok().flatten();
            value["completionAck"] = ack.clone().unwrap_or(Value::Null);
            let matched = ack.as_ref().is_some_and(|ack| {
                ack["generation"] == value["generation"] && ack["graph"] == "complete"
                    && ack["persistence"] == "complete"
                    && ack["model"] == if self.backend.graph_only { "graph-only" } else {
                        self.backend.memory_manager.embedding_telemetry_id()
                    }
                    && ack["embedding"] == if self.backend.graph_only { "not_required" } else { "complete" }
            });
            let snapshots_match = state.operation_snapshots(&self.backend.workspace_folders).ok()
                .and_then(|(_, snapshots)| serde_json::to_value(snapshots).ok())
                .is_some_and(|snapshots| {
                    ack.as_ref()
                        .is_some_and(|ack| ack["snapshots"] == snapshots)
                });
            if !matched || !snapshots_match {
                value["freshness"] = serde_json::json!("stale");
                if let Some(workspaces) = value["workspaces"].as_array_mut() {
                    for workspace in workspaces { workspace["freshness"] = serde_json::json!("stale"); }
                }
            }
        }
        Ok(value)
    }

    pub(super) async fn tool_reindex_workspace(&self, args: Value) -> Result<Value, String> {
        if args.get("operationId").is_some() {
            return self.backend.index_operation(&args).await;
        }
        let _guard = crate::index_operation::mutation_lock(&self.backend.workspace_folders[0])
            .await.map_err(str::to_owned)?;
        let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
        // the persistent embedding cache is dropped only on explicit request
        let recompute = recompute_embeddings(&args, force)?;
        tracing::info!("Reindexing workspace (force={}, recomputeEmbeddings={})...", force, recompute);

        if force {
            // Force: clear graph and hash cache for full rebuild
            {
                let mut graph = self.backend.graph.write().await;
                *graph = codegraph::CodeGraph::in_memory()
                    .map_err(|e| format!("Failed to create new graph: {}", e))?;
            }
            self.backend.index_state.lock().await.clear();
        }
        // else: incremental — index_file skips unchanged files via hash cache

        // Reindex the workspace
        let (total, parsed) = if recompute {
            self.backend
                .query_engine
                .invalidate_embedding_cache(&self.backend.project_slug)
                .await?;
            self.backend.index_workspace_with_embeddings(true).await
        } else {
            self.backend.index_workspace_with_embeddings(true).await
        };
        tracing::info!(
            "Reindexed: {} total, {} parsed, {} skipped",
            total,
            parsed,
            total - parsed
        );

        Ok(serde_json::json!({
            "status": "success",
            "message": format!("Reindexed {} files ({} changed, {} skipped)", total, parsed, total - parsed),
            "files_indexed": total,
            "files_parsed": parsed,
            "files_skipped": total - parsed
        }))
    }

    pub(super) async fn tool_index_files(&self, args: Value) -> Result<Value, String> {
        // Accept both "paths" (MCP convention) and "files" (VS Code LM tools)
        let raw: Vec<String> = args
            .get("paths")
            .or_else(|| args.get("files"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        if raw.is_empty() {
            return Err("paths parameter is required (array of file paths)".to_string());
        }

        // Convert file:// URIs to plain paths
        let paths: Vec<PathBuf> = raw
            .iter()
            .map(|s| {
                if let Some(p) = s.strip_prefix("file://") {
                    PathBuf::from(p)
                } else {
                    PathBuf::from(s)
                }
            })
            .collect();

        let (indexed, failed) = self.backend.add_files_to_index(&paths).await;

        Ok(serde_json::json!({
            "status": if failed == 0 { "success" } else { "partial" },
            "files_indexed": indexed,
            "files_failed": failed,
            "message": format!("Indexed {} files ({} failed)", indexed, failed)
        }))
    }

    pub(super) async fn tool_index_directory(&self, args: Value) -> Result<Value, String> {
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or("path parameter is required")?;
        let embed = args.get("embed").and_then(|v| v.as_bool()).unwrap_or(false);
        let dir = PathBuf::from(path);

        let count = self.backend.add_directory_to_index(&dir, embed).await;

        Ok(serde_json::json!({
            "status": "success",
            "files_indexed": count,
            "directory": path,
            "embedded": embed,
            "message": format!("Added {} files from {}{}", count, path,
                if embed { " (with embeddings)" } else { "" })
        }))
    }
}

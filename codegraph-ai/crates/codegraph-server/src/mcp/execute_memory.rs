// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the memory tools of the MCP server.
use super::*;

impl McpServer {
    pub(super) async fn tool_memory_search(&self, args: Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'query' parameter")?;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(10);
        let current_only = args
            .get("currentOnly")
            .or_else(|| args.get("current_only"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let kinds = Self::parse_kinds_filter(&args);
        let tags = Self::parse_tags_filter(&args);

        let config = crate::memory::SearchConfig {
            limit,
            current_only,
            kinds,
            tags,
            ..Default::default()
        };

        let results = self
            .backend
            .memory_manager
            .search(query, &config, &[])
            .await
            .map_err(|e| format!("Memory search failed: {:?}", e))?;

        // Deduplicate by title and commit hash (git-mined commits create duplicates)
        let mut seen_titles = std::collections::HashSet::new();
        let mut seen_commits = std::collections::HashSet::new();
        let results_json: Vec<serde_json::Value> = results
            .iter()
            .filter(|r| {
                // Skip if commit hash already seen
                if let crate::memory::MemorySource::GitHistory { ref commit_hash } =
                    r.memory.source
                {
                    if !seen_commits.insert(commit_hash.clone()) {
                        return false;
                    }
                }
                seen_titles.insert(r.memory.title.clone())
            })
            .map(|r| {
                serde_json::json!({
                    "id": r.memory.id,
                    "title": r.memory.title,
                    "content": r.memory.content,
                    "kind": r.memory.kind.discriminant_name(),
                    "score": r.score,
                    "created_at": r.memory.temporal.created_at.to_rfc3339(),
                    "tags": r.memory.tags,
                })
            })
            .collect();

        Ok(serde_json::json!({
            "results": results_json,
            "total": results_json.len()
        }))
    }

    pub(super) async fn tool_memory_stats(&self) -> Result<Value, String> {
        let graph = self.backend.graph.read().await;
        let result = self
            .backend
            .memory_manager
            .stats_with_links(&graph)
            .await
            .map_err(|e| format!("Failed to get memory stats: {:?}", e))?;

        Ok(result)
    }

    pub(super) async fn tool_memory_store(&self, args: Value) -> Result<Value, String> {
        let kind = args
            .get("kind")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'kind' parameter")?;
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'title' parameter")?;
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'content' parameter")?;
        let tags = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let memory = self.build_memory_node(kind, title, content, &tags, &args)?;

        let id = self
            .backend
            .memory_manager
            .put(memory)
            .await
            .map_err(|e| format!("Failed to store memory: {:?}", e))?;

        Ok(serde_json::json!({
            "id": id,
            "status": "stored"
        }))
    }

    pub(super) async fn tool_memory_get(&self, args: Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'id' parameter")?;

        let result = self
            .backend
            .memory_manager
            .get(id)
            .await
            .map_err(|e| format!("Failed to get memory: {:?}", e))?;

        match result {
            Some(memory) => Ok(serde_json::json!({
                "id": memory.id,
                "title": memory.title,
                "content": memory.content,
                "kind": memory.kind.discriminant_name(),
                "tags": memory.tags,
                "created_at": memory.temporal.created_at.to_rfc3339(),
                "invalidated": memory.temporal.invalid_at.is_some(),
            })),
            None => Ok(serde_json::json!({
                "error": "Memory not found"
            })),
        }
    }

    pub(super) async fn tool_memory_context(&self, args: Value) -> Result<Value, String> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'uri' parameter")?;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(5);

        // Find code nodes at the given location and search for related memories
        let url =
            tower_lsp::lsp_types::Url::parse(uri).map_err(|_| "Invalid URI".to_string())?;
        let path = url
            .to_file_path()
            .map_err(|_| "Invalid file path".to_string())?;
        let path_str = path.to_string_lossy().to_string();

        // Search for memories related to this file
        let current_only = args
            .get("currentOnly")
            .or_else(|| args.get("current_only"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let kinds = Self::parse_kinds_filter(&args);
        let tags = Self::parse_tags_filter(&args);
        let config = crate::memory::SearchConfig {
            limit,
            current_only,
            kinds,
            tags,
            ..Default::default()
        };

        let results = self
            .backend
            .memory_manager
            .search(&path_str, &config, &[])
            .await
            .map_err(|e| format!("Memory search failed: {:?}", e))?;

        // Deduplicate by title and commit hash (git-mined commits create duplicates)
        let mut seen_titles = std::collections::HashSet::new();
        let mut seen_commits = std::collections::HashSet::new();
        let results_json: Vec<serde_json::Value> = results
            .iter()
            .filter(|r| {
                if let crate::memory::MemorySource::GitHistory { ref commit_hash } =
                    r.memory.source
                {
                    if !seen_commits.insert(commit_hash.clone()) {
                        return false;
                    }
                }
                seen_titles.insert(r.memory.title.clone())
            })
            .map(|r| {
                serde_json::json!({
                    "id": r.memory.id,
                    "title": r.memory.title,
                    "content": r.memory.content,
                    "kind": r.memory.kind.discriminant_name(),
                    "score": r.score,
                    "tags": r.memory.tags,
                })
            })
            .collect();

        Ok(serde_json::json!({
            "uri": uri,
            "memories": results_json,
            "total": results_json.len()
        }))
    }

    pub(super) async fn tool_memory_invalidate(&self, args: Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'id' parameter")?;

        // Try to invalidate — idempotent: re-invalidating an already-invalidated
        // memory succeeds silently (returns "already_invalidated" status).
        match self
            .backend
            .memory_manager
            .invalidate(id, "Invalidated via MCP")
            .await
        {
            Ok(()) => Ok(serde_json::json!({
                "id": id,
                "status": "invalidated"
            })),
            Err(e) => {
                let err_str = format!("{:?}", e);
                // If the memory doesn't exist in the primary index, check if it's
                // already invalidated (visible via get_all_memories with currentOnly=false)
                if err_str.contains("not found") || err_str.contains("Not found") {
                    // Check if it exists as an invalidated memory
                    let all_memories = self
                        .backend
                        .memory_manager
                        .get_all_memories(false)
                        .await
                        .unwrap_or_default();
                    let is_already_invalidated =
                        all_memories.iter().any(|m| m.id.to_string() == id);
                    if is_already_invalidated {
                        Ok(serde_json::json!({
                            "id": id,
                            "status": "already_invalidated"
                        }))
                    } else {
                        Err(format!("Memory not found: {}", id))
                    }
                } else {
                    Err(format!("Failed to invalidate memory: {}", err_str))
                }
            }
        }
    }

    pub(super) async fn tool_memory_list(&self, args: Value) -> Result<Value, String> {
        let current_only = args
            .get("currentOnly")
            .or_else(|| args.get("current_only"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(50);
        let offset = args
            .get("offset")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(0);
        let kinds = Self::parse_kinds_filter(&args);
        let tags = Self::parse_tags_filter(&args);

        let all_memories = self
            .backend
            .memory_manager
            .get_all_memories(current_only)
            .await
            .map_err(|e| format!("Failed to list memories: {:?}", e))?;

        // Apply kinds/tags filters and deduplicate by title + commit hash
        let mut seen_titles = std::collections::HashSet::new();
        let mut seen_commits = std::collections::HashSet::new();
        let filtered: Vec<&crate::memory::MemoryNode> = all_memories
            .iter()
            .filter(|m| {
                if !kinds.is_empty()
                    && !kinds.iter().any(|k| Self::kind_matches_filter(k, &m.kind))
                {
                    return false;
                }
                if !tags.is_empty() && !tags.iter().any(|t| m.tags.contains(t)) {
                    return false;
                }
                // Deduplicate by commit hash (git-mined commits create duplicates)
                if let crate::memory::MemorySource::GitHistory { ref commit_hash } =
                    m.source
                {
                    if !seen_commits.insert(commit_hash.clone()) {
                        return false;
                    }
                }
                seen_titles.insert(m.title.clone())
            })
            .collect();

        let total = filtered.len();
        let memories_json: Vec<serde_json::Value> = filtered
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|m| {
                serde_json::json!({
                    "id": m.id,
                    "title": m.title,
                    "kind": m.kind.discriminant_name(),
                    "tags": m.tags,
                    "created_at": m.temporal.created_at.to_rfc3339(),
                    "invalidated": m.temporal.invalid_at.is_some(),
                })
            })
            .collect();

        Ok(serde_json::json!({
            "memories": memories_json,
            "total": total,
            "offset": offset,
            "limit": limit,
        }))
    }
}

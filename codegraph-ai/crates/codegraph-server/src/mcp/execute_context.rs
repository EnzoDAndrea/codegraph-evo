// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the context and analysis tools of the MCP server.
use super::*;

impl McpServer {
    pub(super) async fn tool_get_ai_context(&self, args: Value) -> Result<Value, String> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'uri' parameter")?;
        let line = args
            .get("line")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(0);
        let intent = args
            .get("intent")
            .or_else(|| args.get("context_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("explain");
        let max_tokens = args
            .get("maxTokens")
            .or_else(|| args.get("max_tokens"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(4000);

        let url =
            tower_lsp::lsp_types::Url::parse(uri).map_err(|_| "Invalid URI".to_string())?;
        let path = url
            .to_file_path()
            .map_err(|_| "Invalid file path".to_string())?;
        let path_str = path.to_string_lossy().to_string();

        let graph = self.backend.graph.read().await;
        let result = crate::domain::ai_context::get_ai_context(
            &graph, &path_str, line, intent, max_tokens,
        )
        .ok_or_else(|| {
            format!("No symbols found in '{uri}'. Try indexing the workspace first.")
        })?;

        let mut json = serde_json::to_value(result).map_err(|e| e.to_string())?;

        // Phase 2: auto-augment with indexed doc chunks if any
        // exist. Search by filename + directory name to catch
        // both "auth.rs" and "auth module" mentions in docs.
        let file_stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let parent_name = path
            .parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let doc_query = if parent_name.is_empty() {
            file_stem.clone()
        } else {
            format!("{} {}", parent_name, file_stem)
        };
        if !doc_query.is_empty() {
            if let Ok(doc_results) =
                self.backend.memory_manager.search_docs(&doc_query, 2).await
            {
                if !doc_results.is_empty() {
                    let doc_chunks: Vec<serde_json::Value> = doc_results
                        .iter()
                        .map(|r| {
                            serde_json::json!({
                                "section": r.chunk.heading_path.join(" > "),
                                "source": r.chunk.source_file,
                                "content": r.chunk.content,
                                "score": (r.score * 1000.0).round() / 1000.0,
                            })
                        })
                        .collect();
                    if let Some(obj) = json.as_object_mut() {
                        obj.insert("design_context".to_string(), serde_json::json!({
                            "note": "Relevant sections from indexed project docs (via codegraph_index_markdown)",
                            "chunks": doc_chunks,
                        }));
                    }
                }
            }
        }

        Ok(json)
    }

    pub(super) async fn tool_get_edit_context(&self, args: Value) -> Result<Value, String> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'uri' parameter")?;
        let line = args
            .get("line")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .ok_or("Missing 'line' parameter")?;
        let max_tokens = args
            .get("maxTokens")
            .or_else(|| args.get("max_tokens"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(8000);

        let file_path = tower_lsp::lsp_types::Url::parse(uri)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let result = crate::domain::edit_context::get_edit_context(
            &self.backend.graph,
            &self.backend.query_engine,
            &self.backend.memory_manager,
            &self.backend.workspace_folders,
            &file_path,
            uri,
            line,
            max_tokens,
        )
        .await;
        Ok(match result {
            Ok(ctx) => serde_json::to_value(&ctx).unwrap_or_default(),
            Err(e) => serde_json::to_value(&e).unwrap_or_default(),
        })
    }

    pub(super) async fn tool_get_curated_context(&self, args: Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'query' parameter")?;
        let uri = args.get("uri").and_then(|v| v.as_str());
        let max_tokens = args
            .get("maxTokens")
            .or_else(|| args.get("max_tokens"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(8000);
        let max_symbols = args
            .get("maxSymbols")
            .or_else(|| args.get("max_symbols"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(5);

        let anchor_path: Option<String> = uri.and_then(|u| {
            tower_lsp::lsp_types::Url::parse(u)
                .ok()
                .and_then(|parsed| parsed.to_file_path().ok())
                .map(|p| p.to_string_lossy().to_string())
        });
        let result = crate::domain::curated_context::get_curated_context(
            &self.backend.graph,
            &self.backend.query_engine,
            &self.backend.memory_manager,
            query,
            anchor_path.as_deref(),
            max_tokens,
            max_symbols,
        )
        .await;
        Ok(match result {
            Ok(ctx) => serde_json::to_value(&ctx).unwrap_or_default(),
            Err(e) => serde_json::to_value(&e).unwrap_or_default(),
        })
    }

    pub(super) async fn tool_find_related_tests(&self, args: Value) -> Result<Value, String> {
        let node_id = args
            .get("nodeId")
            .or_else(|| args.get("node_id"))
            .and_then(|v| v.as_str())
            .and_then(parse_node_id);
        let supplied_uri = args.get("uri").and_then(|v| v.as_str());
        let derived_uri = if supplied_uri.is_none() {
            let graph = self.backend.graph.read().await;
            node_id
                .and_then(|id| graph.get_node(id).ok())
                .and_then(|n| n.properties.get_string("path"))
                .and_then(|p| tower_lsp::lsp_types::Url::from_file_path(p).ok())
                .map(|u| u.to_string())
        } else {
            None
        };
        let uri = supplied_uri
            .or(derived_uri.as_deref())
            .ok_or("Provide nodeId or uri+line")?;
        let line = args
            .get("line")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(0);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(10);

        // Resolve file path
        let url = match tower_lsp::lsp_types::Url::parse(uri) {
            Ok(u) => u,
            Err(_) => {
                return Ok(serde_json::json!({
                    "tests": [],
                    "message": "Invalid URI"
                }))
            }
        };
        let file_path = match url.to_file_path() {
            Ok(p) => p,
            Err(_) => {
                return Ok(serde_json::json!({
                    "tests": [],
                    "message": "Invalid file path"
                }))
            }
        };
        let path_str = file_path.to_string_lossy().to_string();

        // Resolve target node (with fallback to nearest symbol)
        let (target_node_id, used_fallback, symbol_name) = match if let Some(id) = node_id {
            Some((id, false))
        } else {
            self.find_nearest_node_with_fallback(uri, line).await
        } {
            Some((id, fallback)) => {
                let name = {
                    let graph = self.backend.graph.read().await;
                    graph
                        .get_node(id)
                        .ok()
                        .map(|n| node_props::name(n).to_string())
                        .unwrap_or_default()
                };
                (Some(id), fallback, name)
            }
            None => (None, false, String::new()),
        };

        let params = crate::domain::related_tests::FindRelatedTestsParams {
            path: path_str.clone(),
            target_node_id,
            limit,
        };

        let graph = self.backend.graph.read().await;
        let result = crate::domain::related_tests::find_related_tests(
            &graph,
            &self.backend.query_engine,
            params,
        )
        .await;

        let entry = |t: &crate::domain::related_tests::RelatedTestEntry| {
            let mut value = serde_json::json!({
                "name": t.name,
                "id": t.node_id.to_string(),
                "relationship": t.relationship,
                "path": t.path,
                "line": t.line,
                "relationships": t.relations,
                "test_rule": t.test_rule,
            });
            if let Some(role) = &t.framework_role {
                value["frameworkRole"] = serde_json::json!(role);
                value["title"] = serde_json::json!(t.title);
            }
            value
        };
        let tests: Vec<_> = result.tests.iter().map(entry).collect();
        let non_case_tests: Vec<_> = result.non_case_tests.iter().map(entry).collect();

        let mut response = if let Some(target_id) = target_node_id {
            serde_json::json!({
                "target_id": target_id.to_string(),
                "symbol_name": symbol_name,
                "tests": tests,
                "total": tests.len(),
            })
        } else {
            serde_json::json!({
                "file": path_str,
                "tests": tests,
                "total": tests.len(),
            })
        };

        if let Some(obj) = response.as_object_mut() {
            obj.insert("truncated".into(), serde_json::json!(result.truncated));
            obj.insert("returned".into(),serde_json::json!(tests.len()));
            obj.insert("hasMore".into(),serde_json::json!(result.total>tests.len()));
            obj.insert("countQuality".into(),serde_json::json!("exact_discovery"));
            obj.insert("total".into(), serde_json::json!(result.total));
            obj.insert(
                "complete".into(),
                serde_json::json!(result.complete && !used_fallback),
            );
            obj.insert(
                "unresolved_count".into(),
                serde_json::json!(result.unresolved_count),
            );
            obj.insert(
                "unresolved_call_sites".into(),
                serde_json::json!(result.unresolved_call_sites),
            );
            obj.insert(
                "status".into(),
                serde_json::json!(if used_fallback {
                    "target_ambiguous"
                } else {
                    result.status.as_str()
                }),
            );
            obj.insert("diagnostics".into(), serde_json::json!(result.diagnostics));
            obj.insert("counts_by_class".into(), result.counts_by_class.clone());
            obj.insert("discovery".into(), result.discovery.clone());
            if !non_case_tests.is_empty() {
                obj.insert("nonCaseTests".into(), serde_json::json!(non_case_tests));
            }
        }
        if used_fallback {
            if let Some(obj) = response.as_object_mut() {
                obj.insert("used_fallback".to_string(), serde_json::json!(true));
                obj.insert(
                    "fallback_message".to_string(),
                    serde_json::json!(format!(
                        "No symbol at line {}. Using nearest symbol '{}' instead.",
                        line, symbol_name
                    )),
                );
            }
        }

        Ok(bounded_sites(serde_json::to_value(response).map_err(|e| e.to_string())?, &args))
    }

    pub(super) async fn tool_analyze_complexity(&self, args: Value) -> Result<Value, String> {
        let uri = args
            .get("uri")
            .and_then(|v| v.as_str())
            .ok_or("Missing 'uri' parameter")?;
        let line = args.get("line").and_then(|v| v.as_u64()).map(|v| v as u32);
        let threshold = args
            .get("threshold")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .unwrap_or(10);
        let summary_only = args
            .get("summary")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let url =
            tower_lsp::lsp_types::Url::parse(uri).map_err(|_| "Invalid URI".to_string())?;
        let path = url
            .to_file_path()
            .map_err(|_| "Invalid file path".to_string())?;
        let graph = self.backend.graph.read().await;
        let path_str = path.to_string_lossy().to_string();
        let file_nodes = graph
            .query()
            .property("path", path_str)
            .execute()
            .unwrap_or_default();
        let result = crate::handlers::metrics::analyze_file_complexity(
            &graph,
            &file_nodes,
            line,
            threshold,
        );

        let functions: Vec<serde_json::Value> = result
            .functions
            .iter()
            .map(|f| {
                serde_json::json!({
                    "name": f.name,
                    "complexity": f.complexity,
                    "grade": f.grade.to_string(),
                    "node_id": f.node_id.to_string(),
                    "line_start": f.line_start,
                    "line_end": f.line_end,
                    "details": {
                        "complexity_branches": f.details.complexity_branches,
                        "complexity_loops": f.details.complexity_loops,
                        "complexity_logical_ops": f.details.complexity_logical_ops,
                        "complexity_nesting": f.details.complexity_nesting,
                        "complexity_exceptions": f.details.complexity_exceptions,
                        "complexity_early_returns": f.details.complexity_early_returns,
                        "lines_of_code": f.details.lines_of_code,
                    }
                })
            })
            .collect();

        let summary = serde_json::json!({
            "total_functions": result.functions.len(),
            "average_complexity": result.average_complexity,
            "max_complexity": result.max_complexity,
            "above_threshold": result.functions_above_threshold,
            "threshold": result.threshold,
            "overall_grade": result.overall_grade.to_string(),
        });

        if summary_only {
            Ok(serde_json::json!({ "summary": summary }))
        } else if functions.is_empty() {
            Ok(serde_json::json!({
                "functions": [],
                "summary": summary,
                "recommendations": [],
                "note": "No functions found in this file. This may indicate: (1) the language parser doesn't extract function-level details for this file type, (2) the file doesn't contain any functions, or (3) the workspace needs to be re-indexed."
            }))
        } else {
            Ok(serde_json::json!({
                "functions": functions,
                "summary": summary,
                "recommendations": result.recommendations,
            }))
        }
    }

    pub(super) async fn tool_pr_context(&self, args: Value) -> Result<Value, String> {
        let base = args
            .get("baseBranch")
            .and_then(|v| v.as_str())
            .unwrap_or("main");
        let compact = args
            .get("compact")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let as_markdown = args
            .get("format")
            .and_then(|v| v.as_str())
            .map(|f| f == "markdown")
            .unwrap_or(false);

        let workspace_root = self
            .backend
            .workspace_folders
            .first()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string());

        // Resolve the base ref. In CI (GitHub Actions etc.) the
        // checkout is a detached HEAD and the base branch only
        // exists as a remote-tracking ref (origin/main), not a
        // local branch. Try the bare ref first (works locally),
        // then fall back to origin/<ref> (works in CI).
        let base = {
            let probe = tokio::process::Command::new("git")
                .args(["rev-parse", "--verify", "--quiet", base])
                .current_dir(&workspace_root)
                .output()
                .await;
            let bare_ok = probe.map(|o| o.status.success()).unwrap_or(false);
            if bare_ok {
                base.to_string()
            } else {
                let remote = format!("origin/{}", base);
                let probe2 = tokio::process::Command::new("git")
                    .args(["rev-parse", "--verify", "--quiet", &remote])
                    .current_dir(&workspace_root)
                    .output()
                    .await;
                if probe2.map(|o| o.status.success()).unwrap_or(false) {
                    remote
                } else {
                    base.to_string() // let the diff surface the error
                }
            }
        };
        let base = base.as_str();

        // ── Step 1: git diff --name-only for file list ──
        let name_output = tokio::process::Command::new("git")
            .args(["diff", "--name-only", &format!("{}...HEAD", base)])
            .current_dir(&workspace_root)
            .output()
            .await
            .map_err(|e| format!("git diff failed: {}", e))?;

        if !name_output.status.success() {
            return Err(format!(
                "git diff failed: {}",
                String::from_utf8_lossy(&name_output.stderr).trim()
            ));
        }

        let changed_rel: Vec<String> = String::from_utf8_lossy(&name_output.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect();

        if changed_rel.is_empty() {
            return Ok(serde_json::json!({
                "message": format!("No changed files between {} and HEAD", base),
                "changed_files": 0,
            }));
        }

        let changed_abs: Vec<String> = changed_rel
            .iter()
            .map(|l| {
                std::path::Path::new(&workspace_root)
                    .join(l)
                    .to_string_lossy()
                    .to_string()
            })
            .collect();

        // ── Step 2: git diff --stat for line counts ──
        let stat_output = tokio::process::Command::new("git")
            .args(["diff", "--numstat", &format!("{}...HEAD", base)])
            .current_dir(&workspace_root)
            .output()
            .await
            .ok();
        let mut lines_added = 0u64;
        let mut lines_removed = 0u64;
        if let Some(out) = &stat_output {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() >= 2 {
                    lines_added += parts[0].parse::<u64>().unwrap_or(0);
                    lines_removed += parts[1].parse::<u64>().unwrap_or(0);
                }
            }
        }

        // ── Step 3: git diff with function context for change classification ──
        let diff_full = tokio::process::Command::new("git")
            .args(["diff", "-U0", "--no-color", &format!("{}...HEAD", base)])
            .current_dir(&workspace_root)
            .output()
            .await
            .ok();

        // Parse diff hunks to find which line ranges changed per file
        let mut file_changed_lines: std::collections::HashMap<String, Vec<(u32, u32)>> =
            std::collections::HashMap::new();
        if let Some(out) = &diff_full {
            let diff_text = String::from_utf8_lossy(&out.stdout);
            let mut current_file: Option<String> = None;
            for line in diff_text.lines() {
                if line.starts_with("+++ b/") {
                    let rel = &line[6..];
                    current_file = Some(
                        std::path::Path::new(&workspace_root)
                            .join(rel)
                            .to_string_lossy()
                            .to_string(),
                    );
                } else if line.starts_with("@@ ") {
                    // Parse @@ -old,count +new,count @@
                    if let Some(ref f) = current_file {
                        if let Some(plus) = line.find('+') {
                            let after = &line[plus + 1..];
                            let end = after.find(' ').unwrap_or(after.len());
                            let range = &after[..end];
                            let parts: Vec<&str> = range.split(',').collect();
                            let start: u32 = parts[0].parse().unwrap_or(0);
                            let count: u32 =
                                parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(1);
                            file_changed_lines
                                .entry(f.clone())
                                .or_default()
                                .push((start, start + count));
                        }
                    }
                }
            }
        }

        // ── Step 4: graph analysis per changed function ──
        let graph = self.backend.graph.read().await;
        let mut file_impacts = Vec::new();
        let mut all_callers = Vec::new();
        let mut all_tests = Vec::new();
        let mut untested_functions = Vec::new();
        let mut total_direct = 0usize;
        // Callers of signature-changed functions — the ones that can
        // actually break. Body-only changes don't break callers, so
        // they shouldn't drive the risk level or blast radius.
        let mut breaking_callers = 0usize;
        let mut all_affected_files = std::collections::HashSet::new();
        let mut func_details = Vec::new();

        for (idx, file) in changed_abs.iter().enumerate() {
            let file_nodes: Vec<(codegraph::NodeId, String, u32, u32)> = graph
                .iter_nodes()
                .filter(|(_, n)| {
                    n.node_type == codegraph::NodeType::Function
                        && n.properties
                            .get_string("path")
                            .map_or(false, |p| p == file.as_str())
                })
                .map(|(id, n)| {
                    let name = crate::domain::node_props::name(n).to_string();
                    let ls = crate::domain::node_props::line_start(n);
                    let le = crate::domain::node_props::line_end(n);
                    (id, name, ls, le)
                })
                .collect();

            let changed_ranges = file_changed_lines.get(file);
            let mut changed_func_names: Vec<&str> = Vec::new();

            for (node_id, func_name, line_start, line_end) in &file_nodes {
                // #85: Classify change type based on diff hunks
                let change_type = if let Some(ranges) = changed_ranges {
                    let func_touched = ranges
                        .iter()
                        .any(|(s, e)| *s <= *line_end && *e >= *line_start);
                    let sig_line_touched = ranges
                        .iter()
                        .any(|(s, e)| *s <= *line_start && *e >= *line_start);
                    if !func_touched {
                        "unchanged"
                    } else if sig_line_touched {
                        "signature_changed"
                    } else {
                        "body_changed"
                    }
                } else {
                    "unknown"
                };

                if change_type == "unchanged" {
                    continue;
                }
                changed_func_names.push(func_name.as_str());

                // Collect callers. Only genuine call edges: a raw
                // incoming-neighbor scan also returns the containing
                // file/class `Contains` edge, which would report the
                // declaring file as a breaking caller of every function.
                // Same filter as the CodeLens handler, so PR-review and
                // CodeLens agree on the count as well as on what a test
                // caller is.
                let mut caller_count = 0u32;
                let mut has_test_caller = false;
                if let Ok(neighbors) = graph.get_neighbors_by_edge_type(
                    *node_id,
                    codegraph::Direction::Incoming,
                    codegraph::EdgeType::Calls,
                ) {
                    for caller_id in neighbors {
                        if let Ok(caller) = graph.get_node(caller_id) {
                            let cname = crate::domain::node_props::name(caller);
                            let cfile = caller.properties.get_string("path").unwrap_or("");
                            // Shared classifier (structural is_test marker + name/path
                            // heuristics) so PR-review and CodeLens agree on what a test
                            // caller is.
                            let is_test = crate::domain::node_props::is_test_like(caller);
                            // Callers under examples/ (and doctests) exercise the
                            // function at runtime — count them as coverage, not as
                            // breakable production callers. This is what covers code
                            // driven only by eval/example harnesses.
                            let is_exercising = !is_test
                                && (cfile.contains("/examples/")
                                    || cfile.contains("/benches/"));

                            if is_test || is_exercising {
                                has_test_caller = true;
                                all_tests.push(serde_json::json!({
                                    "test": cname, "file": cfile, "covers": func_name,
                                }));
                            } else {
                                all_affected_files.insert(cfile.to_string());
                                caller_count += 1;
                                if !compact {
                                    all_callers.push(serde_json::json!({
                                        "caller": cname, "file": cfile,
                                        "calls": func_name, "breaking": change_type == "signature_changed",
                                    }));
                                }
                            }
                        }
                    }
                }
                total_direct += caller_count as usize;
                if change_type == "signature_changed" {
                    breaking_callers += caller_count as usize;
                }

                // #87: Test gap — function has no test callers.
                // Skip functions that ARE tests (they don't need
                // their own coverage) and trivial getters/setters.
                let fn_is_test = graph
                    .get_node(*node_id)
                    .ok()
                    .is_some_and(|n| crate::domain::node_props::is_test(n))
                    || func_name.to_lowercase().starts_with("test_")
                    || func_name.to_lowercase().contains("_test")
                    || changed_rel[idx].contains("/tests/")
                    || changed_rel[idx].contains("_test.");
                if !has_test_caller && !fn_is_test {
                    untested_functions.push(serde_json::json!({
                        "function": func_name,
                        "file": &changed_rel[idx],
                        "change_type": change_type,
                        "callers": caller_count,
                    }));
                }

                // #88: Complexity (current value from graph, if stored)
                let complexity = graph
                    .get_node(*node_id)
                    .ok()
                    .and_then(|n| {
                        n.properties
                            .get_string("cyclomatic_complexity")
                            .and_then(|s| s.parse::<u32>().ok())
                    })
                    .unwrap_or(0);

                if !compact {
                    func_details.push(serde_json::json!({
                        "name": func_name,
                        "file": &changed_rel[idx],
                        "change_type": change_type,
                        "callers": caller_count,
                        "has_tests": has_test_caller,
                        "complexity": complexity,
                    }));
                }
            }

            let rel = &changed_rel[idx];
            file_impacts.push(serde_json::json!({
                "file": rel,
                "functions_changed": changed_func_names.len(),
                "functions": changed_func_names,
            }));
        }

        // Dedup tests
        let unique_tests: Vec<_> = {
            let mut seen = std::collections::HashSet::new();
            all_tests
                .into_iter()
                .filter(|t| seen.insert(t["test"].as_str().unwrap_or("").to_string()))
                .collect()
        };

        // Dedup test gaps by (function, file) — incremental indexing
        // can leave duplicate function nodes in the graph.
        let untested_functions: Vec<_> = {
            let mut seen = std::collections::HashSet::new();
            untested_functions
                .into_iter()
                .filter(|f| {
                    let key = format!(
                        "{}::{}",
                        f["function"].as_str().unwrap_or(""),
                        f["file"].as_str().unwrap_or(""),
                    );
                    seen.insert(key)
                })
                .collect()
        };

        // Affected modules
        let affected_modules: Vec<String> = {
            let mut mods: Vec<String> = all_affected_files
                .iter()
                .filter_map(|f| std::path::Path::new(f).parent())
                .map(|p| {
                    let s = p.to_string_lossy().to_string();
                    s.rsplit('/')
                        .take(3)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .collect();
            mods.sort();
            mods
        };

        // #86: Check indexed docs for stale-doc warnings
        let mut stale_doc_warnings = Vec::new();
        for rel_file in &changed_rel {
            let stem = std::path::Path::new(rel_file)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if !stem.is_empty() {
                if let Ok(results) = self.backend.memory_manager.search_docs(&stem, 1).await
                {
                    for r in results {
                        if r.score > 0.5 {
                            stale_doc_warnings.push(serde_json::json!({
                                "changed_file": rel_file,
                                "doc_source": r.chunk.source_file,
                                "doc_section": r.chunk.heading_path.join(" > "),
                                "relevance": (r.score * 100.0).round() / 100.0,
                                "warning": format!(
                                    "PR modifies '{}' which is described in '{}' section '{}'. Doc may need updating.",
                                    rel_file, r.chunk.source_file, r.chunk.heading_path.join(" > ")
                                ),
                            }));
                        }
                    }
                }
            }
        }

        // #90: git blame for reviewer hints
        let mut blame_authors: std::collections::HashMap<String, u32> =
            std::collections::HashMap::new();
        for rel_file in &changed_rel {
            if let Ok(blame_out) = tokio::process::Command::new("git")
                .args(["blame", "--porcelain", rel_file])
                .current_dir(&workspace_root)
                .output()
                .await
            {
                if blame_out.status.success() {
                    for line in String::from_utf8_lossy(&blame_out.stdout).lines() {
                        if let Some(author) = line.strip_prefix("author ") {
                            *blame_authors.entry(author.trim().to_string()).or_default() +=
                                1;
                        }
                    }
                }
            }
        }
        let mut top_authors: Vec<_> = blame_authors.into_iter().collect();
        top_authors.sort_by(|a, b| b.1.cmp(&a.1));
        let reviewer_hints: Vec<_> = top_authors
            .iter()
            .take(5)
            .map(|(name, lines)| serde_json::json!({"author": name, "lines_owned": lines}))
            .collect();

        drop(graph);

        // Functions actually touched by this PR (denominator for ratios).
        let total_functions: u64 = file_impacts
            .iter()
            .map(|f| f["functions_changed"].as_u64().unwrap_or(0))
            .sum();

        // Risk is driven by what can actually break — callers of
        // signature-changed functions — and by the share of touched
        // functions left untested, NOT by the raw caller count (which
        // body-only changes inflate, e.g. a widely-called helper whose
        // body changed but signature didn't).
        let untested_ratio = if total_functions > 0 {
            untested_functions.len() as f64 / total_functions as f64
        } else {
            0.0
        };
        let risk_level = if breaking_callers > 25
            || (untested_functions.len() > 5 && untested_ratio > 0.5)
        {
            "high"
        } else if breaking_callers > 8
            || (untested_functions.len() > 2 && untested_ratio > 0.25)
        {
            "medium"
        } else {
            "low"
        };

        // #89: Commit-message hint from module locations
        let primary_module = affected_modules
            .first()
            .and_then(|m| m.rsplit('/').next())
            .unwrap_or("core");
        let has_new = func_details
            .iter()
            .any(|f| f["change_type"] == "signature_changed");
        let commit_prefix = if has_new { "feat" } else { "fix" };
        let commit_hint = format!(
            "{}({}): <describe the change>",
            commit_prefix, primary_module
        );

        let mut result = serde_json::json!({
            "base_branch": base,
            "changed_files": changed_rel.len(),
            "lines_added": lines_added,
            "lines_removed": lines_removed,
            "functions_touched": total_functions,
            "direct_callers": total_direct,
            "breaking_callers": breaking_callers,
            "related_tests": unique_tests.len(),
            "untested_functions": untested_functions.len(),
            "affected_modules": affected_modules,
            "risk_level": risk_level,
            "commit_hint": commit_hint,
            "files": file_impacts,
            "message": format!(
                "PR changes {} files (+{}/-{}, {} functions). {} direct callers ({} breaking), {} tests, {} untested. Risk: {}.",
                changed_rel.len(), lines_added, lines_removed, total_functions,
                total_direct, breaking_callers, unique_tests.len(), untested_functions.len(), risk_level,
            ),
        });

        if let Some(obj) = result.as_object_mut() {
            if !compact {
                if !func_details.is_empty() {
                    obj.insert(
                        "function_details".to_string(),
                        serde_json::json!(func_details),
                    );
                }
                if !all_callers.is_empty() {
                    obj.insert("callers".to_string(), serde_json::json!(all_callers));
                }
                if !unique_tests.is_empty() {
                    obj.insert("tests".to_string(), serde_json::json!(unique_tests));
                }
            }
            if !untested_functions.is_empty() {
                obj.insert(
                    "test_gaps".to_string(),
                    serde_json::json!(untested_functions),
                );
            }
            if !stale_doc_warnings.is_empty() {
                obj.insert(
                    "stale_docs".to_string(),
                    serde_json::json!(stale_doc_warnings),
                );
            }
            if !reviewer_hints.is_empty() {
                obj.insert(
                    "suggested_reviewers".to_string(),
                    serde_json::json!(reviewer_hints),
                );
            }
        }

        if as_markdown {
            let risk_emoji = match risk_level {
                "high" => "🔴",
                "medium" => "🟡",
                _ => "🟢",
            };
            let mut md = String::new();
            md.push_str("## 🔍 CodeGraph PR Review\n\n");
            md.push_str(&format!(
                "**{} files changed** (+{}/−{}, {} functions) · Risk: {} **{}**\n\n",
                changed_rel.len(),
                lines_added,
                lines_removed,
                total_functions,
                risk_emoji,
                risk_level,
            ));

            if total_direct > 0 {
                md.push_str(&format!(
                    "### Blast radius\n{} direct caller{} affected ({} breaking)",
                    total_direct,
                    if total_direct == 1 { "" } else { "s" },
                    breaking_callers,
                ));
                if !affected_modules.is_empty() {
                    let mods: Vec<String> = affected_modules
                        .iter()
                        .take(5)
                        .map(|m| format!("`{}`", m))
                        .collect();
                    md.push_str(&format!(" across {}", mods.join(", ")));
                }
                md.push_str("\n\n");
            }

            if !untested_functions.is_empty() {
                md.push_str(&format!(
                    "### ⚠️ Test gaps ({} function{}, 0 coverage)\n",
                    untested_functions.len(),
                    if untested_functions.len() == 1 {
                        ""
                    } else {
                        "s"
                    },
                ));
                for f in untested_functions.iter().take(10) {
                    md.push_str(&format!(
                        "- `{}` ({}) — {}\n",
                        f["function"].as_str().unwrap_or("?"),
                        f["file"].as_str().unwrap_or("?"),
                        f["change_type"].as_str().unwrap_or("changed"),
                    ));
                }
                if untested_functions.len() > 10 {
                    md.push_str(&format!(
                        "- …and {} more\n",
                        untested_functions.len() - 10
                    ));
                }
                md.push('\n');
            }

            if !stale_doc_warnings.is_empty() {
                md.push_str("### 📝 Docs may be stale\n");
                for w in stale_doc_warnings.iter().take(5) {
                    md.push_str(&format!(
                        "- `{}` is described in {} § {}\n",
                        w["changed_file"].as_str().unwrap_or("?"),
                        w["doc_source"].as_str().unwrap_or("?"),
                        w["doc_section"].as_str().unwrap_or("?"),
                    ));
                }
                md.push('\n');
            }

            if !reviewer_hints.is_empty() {
                let revs: Vec<String> = reviewer_hints
                    .iter()
                    .map(|r| {
                        format!(
                            "{} ({} lines)",
                            r["author"].as_str().unwrap_or("?"),
                            r["lines_owned"].as_u64().unwrap_or(0),
                        )
                    })
                    .collect();
                md.push_str(&format!("### Suggested reviewers\n{}\n\n", revs.join(", ")));
            }

            md.push_str(&format!(
                "<sub>Suggested commit: `{}` · {} tests cover the changes</sub>\n",
                commit_hint,
                unique_tests.len(),
            ));
            md.push_str("<sub>🤖 Generated by [CodeGraph](https://github.com/codegraph-ai/CodeGraph)</sub>\n");

            return Ok(serde_json::json!({ "markdown": md }));
        }

        Ok(result)
    }
}

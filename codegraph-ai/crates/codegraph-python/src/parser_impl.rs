// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Stores decorators, class decorators and call lists as JSON
//   properties, adds type alias nodes, filters call sites to function line ranges, and reports syntax errors with line
//   and column.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Implementation of the CodeParser trait for Python
//!
//! This module provides the PythonParser struct that implements the
//! codegraph-parser-api::CodeParser trait, making the Python parser compatible
//! with the unified parser API.

use codegraph::{CodeGraph, NodeId};
use codegraph_parser_api::{CodeParser, FileInfo, ParserConfig, ParserError, ParserMetrics};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Python language parser implementing the CodeParser trait
pub struct PythonParser {
    config: ParserConfig,
    metrics: Mutex<ParserMetrics>,
}

impl PythonParser {
    /// Create a new Python parser with default configuration
    pub fn new() -> Self {
        Self {
            config: ParserConfig::default(),
            metrics: Mutex::new(ParserMetrics::default()),
        }
    }

    /// Create a new Python parser with custom configuration
    pub fn with_config(config: ParserConfig) -> Self {
        Self {
            config,
            metrics: Mutex::new(ParserMetrics::default()),
        }
    }

    /// Update metrics after parsing a file
    fn update_metrics(
        &self,
        success: bool,
        duration: Duration,
        entities: usize,
        relationships: usize,
    ) {
        let mut metrics = self.metrics.lock().unwrap();
        metrics.files_attempted += 1;
        if success {
            metrics.files_succeeded += 1;
        } else {
            metrics.files_failed += 1;
        }
        metrics.total_parse_time += duration;
        metrics.total_entities += entities;
        metrics.total_relationships += relationships;
    }

    /// Convert CodeIR to graph nodes and return FileInfo
    fn ir_to_graph(
        &self,
        ir: &codegraph_parser_api::CodeIR,
        graph: &mut CodeGraph,
        file_path: &Path,
    ) -> Result<FileInfo, ParserError> {
        use codegraph::{EdgeType, NodeType, PropertyMap};
        use std::collections::HashMap;

        let mut node_map: HashMap<String, NodeId> = HashMap::new();
        let mut function_ids = Vec::new();
        let mut class_ids = Vec::new();
        let mut trait_ids = Vec::new();
        let mut import_ids = Vec::new();
        let mut import_nodes: HashMap<String, NodeId> = HashMap::new();

        // Create module/file node
        let file_id = if let Some(ref module) = ir.module {
            let mut props = PropertyMap::new()
                .with("name", module.name.clone())
                .with("path", module.path.clone())
                .with("language", module.language.clone())
                .with("line_count", module.line_count.to_string());

            if let Some(ref doc) = module.doc_comment {
                props = props.with("doc", doc.clone());
            }

            let id = graph
                .add_node(NodeType::CodeFile, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            node_map.insert(module.name.clone(), id);
            id
        } else {
            // Create a default file node
            let file_name = file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string();
            let props = PropertyMap::new()
                .with("name", file_name.clone())
                .with("path", file_path.display().to_string())
                .with("language", "python");

            let id = graph
                .add_node(NodeType::CodeFile, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            node_map.insert(file_name, id);
            id
        };

        // Add functions
        for func in &ir.functions {
            let mut props = PropertyMap::new()
                .with("name", func.name.rsplit('.').next().unwrap_or(&func.name))
                .with("qualified_name", func.name.clone())
                .with("language", "python")
                .with(
                    "parent_scope",
                    func.name.rsplit_once('.').map(|v| v.0).unwrap_or(""),
                )
                .with("path", file_path.display().to_string())
                .with("signature", func.signature.clone())
                .with("visibility", func.visibility.clone())
                .with("line_start", func.line_start as i64)
                .with("line_end", func.line_end as i64)
                .with("is_async", func.is_async)
                .with("is_static", func.is_static)
                .with("is_test", func.is_test)
                .with("attributes", func.attributes.clone());
            // the decorators, top to bottom
            let element = if func.parent_class.is_some() { "method" } else { "function" };
            let uses: Vec<serde_json::Value> = func.attributes.iter().filter(|a| a.starts_with('@'))
                .map(|a| serde_json::json!({"element": element, "annotation": a})).collect();
            if !uses.is_empty() {
                props = props.with("annotation_uses", serde_json::Value::Array(uses).to_string());
            }

            if let Some(ref doc) = func.doc_comment {
                props = props.with("doc", doc.clone());
            }
            if let Some(ref return_type) = func.return_type {
                props = props.with("return_type", return_type.clone());
            }
            // Detect HTTP route decorators (FastAPI, Flask, Django, etc.)
            if let Some((method, route)) = detect_http_decorator(&func.attributes) {
                props = props
                    .with("http_method", method)
                    .with("route", route)
                    .with("is_entry_point", true);
            }
            if let Some(ref complexity) = func.complexity {
                props = props
                    .with("complexity", complexity.cyclomatic_complexity as i64)
                    .with("complexity_grade", complexity.grade().to_string())
                    .with("complexity_branches", complexity.branches as i64)
                    .with("complexity_loops", complexity.loops as i64)
                    .with(
                        "complexity_logical_ops",
                        complexity.logical_operators as i64,
                    )
                    .with("complexity_nesting", complexity.max_nesting_depth as i64)
                    .with(
                        "complexity_exceptions",
                        complexity.exception_handlers as i64,
                    )
                    .with("complexity_early_returns", complexity.early_returns as i64);
            }
            if let Some(ref body) = func.body_prefix {
                props = props.with("body_prefix", body.clone());
            }

            let func_id = graph
                .add_node(NodeType::Function, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;

            node_map.insert(func.name.clone(), func_id);
            function_ids.push(func_id);

            // Link function to file
            graph
                .add_edge(file_id, func_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }

        // Add classes
        for class in &ir.classes {
            let mut props = PropertyMap::new()
                .with("name", class.name.rsplit('.').next().unwrap_or(&class.name))
                .with("qualified_name", class.name.clone())
                .with("language", "python")
                .with("path", file_path.display().to_string())
                .with("visibility", class.visibility.clone())
                .with("line_start", class.line_start as i64)
                .with("line_end", class.line_end as i64)
                .with("is_abstract", class.is_abstract.to_string());

            if let Some(ref doc) = class.doc_comment {
                props = props.with("doc", doc.clone());
            }
            if let Some(ref body) = class.body_prefix {
                props = props.with("body_prefix", body.clone());
            }
            // the class decorators, top to bottom
            let uses: Vec<serde_json::Value> = class.attributes.iter().filter(|a| a.starts_with('@'))
                .map(|a| serde_json::json!({"element": "type", "annotation": a})).collect();
            if !uses.is_empty() {
                props = props.with("annotation_uses", serde_json::Value::Array(uses).to_string());
            }

            let class_id = graph
                .add_node(NodeType::Class, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;

            node_map.insert(class.name.clone(), class_id);
            class_ids.push(class_id);

            // Link class to file
            graph
                .add_edge(file_id, class_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;

            // Methods are already added via ir.functions with parent_class set
            // Just create edges from class to its methods
            for method in &class.methods {
                let method_name = method.name.clone();
                if let Some(&method_id) = node_map.get(&method_name) {
                    // Link method to class
                    graph
                        .add_edge(class_id, method_id, EdgeType::Contains, PropertyMap::new())
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
        }

        // Add traits (protocols in Python)
        for trait_entity in &ir.traits {
            let mut props = PropertyMap::new()
                .with(
                    "name",
                    trait_entity
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(&trait_entity.name),
                )
                .with("qualified_name", trait_entity.name.clone())
                .with("language", "python")
                .with("path", file_path.display().to_string())
                .with("visibility", trait_entity.visibility.clone())
                .with("line_start", trait_entity.line_start as i64)
                .with("line_end", trait_entity.line_end as i64);

            if let Some(ref doc) = trait_entity.doc_comment {
                props = props.with("doc", doc.clone());
            }
            let uses: Vec<serde_json::Value> = trait_entity.attributes.iter().filter(|a| a.starts_with('@'))
                .map(|a| serde_json::json!({"element": "type", "annotation": a})).collect();
            if !uses.is_empty() {
                props = props.with("annotation_uses", serde_json::Value::Array(uses).to_string());
            }

            let trait_id = graph
                .add_node(NodeType::Interface, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;

            node_map.insert(trait_entity.name.clone(), trait_id);
            trait_ids.push(trait_id);

            // Link trait to file
            graph
                .add_edge(file_id, trait_id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }

        // Add import nodes and relationships
        for import in &ir.imports {
            let imported_module = &import.imported;

            // Create or get import node. only among the file's imports, never one of its
            // definitions or the file itself (`import redis` in redis.py).
            let import_id = if let Some(&existing_id) = import_nodes.get(imported_module) {
                existing_id
            } else {
                // Relative imports (from .foo, from ..bar) are internal
                let is_external = !import.imported.starts_with('.');
                let props = PropertyMap::new()
                    .with("name", imported_module.clone())
                    .with("path", file_path.display().to_string())
                    .with("language", "python")
                    .with("is_external", is_external.to_string());

                let id = graph
                    .add_node(NodeType::Module, props)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
                import_nodes.insert(imported_module.clone(), id);
                node_map.entry(imported_module.clone()).or_insert(id);
                id
            };

            import_ids.push(import_id);

            // Create import edge from file to imported module
            let mut edge_props = PropertyMap::new();
            if let Some(ref alias) = import.alias {
                edge_props = edge_props.with("alias", alias.clone());
            }
            if import.is_wildcard {
                edge_props = edge_props.with("is_wildcard", "true");
            }
            if !import.symbols.is_empty() {
                edge_props = edge_props.with("symbols", import.symbols.clone());
            }
            graph
                .add_edge(file_id, import_id, EdgeType::Imports, edge_props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }

        // every definition retains its own call-site evidence, even
        // when a Python scope contains multiple definitions with the same name.
        for (func, &id) in ir.functions.iter().zip(function_ids.iter()) {
            let calls: Vec<_> = ir
                .calls
                .iter()
                .filter(|c| {
                    c.caller == func.name
                        && c.call_site_line >= func.line_start
                        && c.call_site_line <= func.line_end
                })
                .map(|c| serde_json::json!({"callee": c.callee, "line": c.call_site_line, "isDirect":c.is_direct}))
                .collect();
            let unresolved: Vec<String> = calls
                .iter()
                .filter_map(|c| c["callee"].as_str().map(str::to_owned))
                .collect();
            let node = graph
                .get_node(id)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            let props = node
                .properties
                .clone()
                .with("python_calls", serde_json::to_string(&calls).unwrap())
                .with("unresolved_count", unresolved.len() as i64)
                .with("unresolved_calls", unresolved);
            graph
                .update_node_properties(id, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }

        // Preserve lexical containment without replacing file ownership edges.
        for (qualified, &child_id) in &node_map {
            if let Some((parent, _)) = qualified.rsplit_once('.') {
                if let Some(&parent_id) = node_map.get(parent) {
                    graph
                        .add_edge(parent_id, child_id, EdgeType::Contains, PropertyMap::new())
                        .map_err(|e| ParserError::GraphError(e.to_string()))?;
                }
            }
        }

        // Add inheritance relationships
        for inheritance in &ir.inheritance {
            if let (Some(&child_id), Some(&parent_id)) = (
                node_map.get(&inheritance.child),
                node_map.get(&inheritance.parent),
            ) {
                let edge_props = PropertyMap::new().with("order", inheritance.order.to_string());

                graph
                    .add_edge(child_id, parent_id, EdgeType::Extends, edge_props)
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
        }

        // Add implementation relationships (class implements protocol/interface)
        for impl_rel in &ir.implementations {
            if let (Some(&implementor_id), Some(&trait_id)) = (
                node_map.get(&impl_rel.implementor),
                node_map.get(&impl_rel.trait_name),
            ) {
                graph
                    .add_edge(
                        implementor_id,
                        trait_id,
                        EdgeType::Implements,
                        PropertyMap::new(),
                    )
                    .map_err(|e| ParserError::GraphError(e.to_string()))?;
            }
        }

        // `type X = ...` statements, searchable by name. Added after every in-file map and never in
        // `node_map`: the scoped resolver indexes Function/Class/Interface only, so nothing targets them.
        let declarations = ir
            .module
            .iter()
            .flat_map(|m| m.attributes.iter())
            .filter_map(|a| a.strip_prefix(crate::extractor::DECLARATION_ATTRIBUTE))
            .filter_map(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
        for declaration in declarations {
            let text = |key: &str| declaration[key].as_str().unwrap_or("").to_owned();
            let scope = text("scope");
            let props = PropertyMap::new()
                .with("name", text("name"))
                .with("qualified_name", text("qualified"))
                .with("language", "python")
                .with("parent_scope", scope.clone())
                .with("path", file_path.display().to_string())
                .with("signature", text("signature"))
                .with("visibility", text("visibility"))
                .with("line_start", declaration["lineStart"].as_i64().unwrap_or(0))
                .with("line_end", declaration["lineEnd"].as_i64().unwrap_or(0))
                .with("python_declaration_kind", "type_alias")
                .with("references_tracked", false);
            let id = graph
                .add_node(NodeType::Type, props)
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
            let container = node_map.get(&scope).copied().filter(|_| !scope.is_empty()).unwrap_or(file_id);
            graph
                .add_edge(container, id, EdgeType::Contains, PropertyMap::new())
                .map_err(|e| ParserError::GraphError(e.to_string()))?;
        }

        // Count source lines
        let line_count = if let Some(ref module) = ir.module {
            module.line_count
        } else {
            0
        };

        Ok(FileInfo {
            file_path: file_path.to_path_buf(),
            file_id,
            functions: function_ids,
            classes: class_ids,
            traits: trait_ids,
            imports: import_ids,
            parse_time: Duration::ZERO, // Will be set by caller
            line_count,
            byte_count: 0, // Will be set by caller
        })
    }
}

impl Default for PythonParser {
    fn default() -> Self {
        Self::new()
    }
}

impl CodeParser for PythonParser {
    fn language(&self) -> &str {
        "python"
    }

    fn file_extensions(&self) -> &[&str] {
        &[".py", ".pyw"]
    }

    fn parse_file(&self, path: &Path, graph: &mut CodeGraph) -> Result<FileInfo, ParserError> {
        let start = Instant::now();

        // Check file extension
        if !self.can_parse(path) {
            return Err(ParserError::ParseError(
                path.to_path_buf(),
                "Invalid file extension for Python parser".to_string(),
            ));
        }

        // Read file
        let source = std::fs::read_to_string(path)
            .map_err(|e| ParserError::IoError(path.to_path_buf(), e))?;

        // Check file size
        let byte_count = source.len();
        if byte_count > self.config.max_file_size {
            self.update_metrics(false, start.elapsed(), 0, 0);
            return Err(ParserError::FileTooLarge(path.to_path_buf(), byte_count));
        }

        // Parse source
        let mut file_info = self.parse_source(&source, path, graph)?;
        file_info.byte_count = byte_count;

        Ok(file_info)
    }

    fn parse_source(
        &self,
        source: &str,
        file_path: &Path,
        graph: &mut CodeGraph,
    ) -> Result<FileInfo, ParserError> {
        let start = Instant::now();

        // Check size limit
        if source.len() > self.config.max_file_size {
            self.update_metrics(false, start.elapsed(), 0, 0);
            return Err(ParserError::FileTooLarge(
                file_path.to_path_buf(),
                source.len(),
            ));
        }

        // Extract entities using existing extractor
        // Convert ParserConfig to old config format
        let old_config = crate::config::ParserConfig {
            include_private: !self.config.skip_private,
            include_tests: !self.config.skip_tests,
            max_file_size: self.config.max_file_size,
            parallel: self.config.parallel,
            num_threads: self.config.parallel_workers,
            ..Default::default()
        };

        let ir = crate::extractor::extract(source, file_path, &old_config).map_err(|e| {
            self.update_metrics(false, start.elapsed(), 0, 0);
            let _ = graph.add_node(
                codegraph::NodeType::CodeFile,
                codegraph::PropertyMap::new()
                    .with("path", file_path.display().to_string())
                    .with("language", "python")
                    .with("parse_error", true),
            );
            // a syntax error of the parser is a syntax error, with its position
            if let Some(rest) = e.strip_prefix("Syntax error at line ") {
                let mut parts = rest.splitn(2, ", column ");
                let line = parts.next().and_then(|l| l.trim().parse::<usize>().ok()).unwrap_or(0);
                let column = parts.next().and_then(|c| c.split(':').next()).and_then(|c| c.trim().parse::<usize>().ok()).unwrap_or(0);
                return ParserError::SyntaxError(file_path.to_path_buf(), line, column, "Syntax error".to_string());
            }
            if e.starts_with("Syntax error") {
                return ParserError::SyntaxError(file_path.to_path_buf(), 0, 0, "Syntax error".to_string());
            }
            ParserError::ParseError(file_path.to_path_buf(), e)
        })?;

        // Count entities and relationships
        let entity_count = ir.entity_count();
        let relationship_count = ir.relationship_count();

        // Convert IR to graph, retaining AST binding evidence for scoped resolution.
        let mut file_info = self.ir_to_graph(&ir, graph, file_path)?;
        crate::correctness::annotate(source, file_info.file_id, graph)
            .map_err(ParserError::GraphError)?;

        // Set timing and update metrics
        let duration = start.elapsed();
        file_info.parse_time = duration;
        file_info.byte_count = source.len();

        self.update_metrics(true, duration, entity_count, relationship_count);

        Ok(file_info)
    }

    fn config(&self) -> &ParserConfig {
        &self.config
    }

    fn metrics(&self) -> ParserMetrics {
        self.metrics.lock().unwrap().clone()
    }

    fn reset_metrics(&mut self) {
        *self.metrics.lock().unwrap() = ParserMetrics::default();
    }
}

/// Detect HTTP route decorators from Python function attributes.
///
/// Recognizes patterns from FastAPI, Flask, Django REST, Starlette:
/// - `@app.get("/path")`, `@router.post("/path")`
/// - `@app.route("/path", methods=["GET"])`
/// - `@api_view(["GET", "POST"])`
fn detect_http_decorator(attributes: &[String]) -> Option<(String, String)> {
    const HTTP_METHODS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options"];

    for attr in attributes {
        let lower = attr.to_lowercase();

        // Pattern: @something.METHOD("/path") — FastAPI, Flask, Starlette
        for method in HTTP_METHODS {
            let pattern = format!(".{}(", method);
            if lower.contains(&pattern) {
                let route = extract_first_string_arg(attr).unwrap_or_else(|| "/".to_string());
                return Some((method.to_uppercase(), route));
            }
        }

        // Pattern: @app.route("/path") or @blueprint.route("/path")
        if lower.contains(".route(") {
            let route = extract_first_string_arg(attr).unwrap_or_else(|| "/".to_string());
            // Try to extract methods= from the decorator
            let method = if lower.contains("methods") {
                for m in HTTP_METHODS {
                    if lower.contains(&m.to_uppercase()) || lower.contains(m) {
                        return Some((m.to_uppercase(), route));
                    }
                }
                "GET".to_string()
            } else {
                "GET".to_string()
            };
            return Some((method, route));
        }

        // Pattern: @api_view(["GET"]) — Django REST framework
        if lower.contains("api_view(") {
            let method = HTTP_METHODS
                .iter()
                .find(|m| lower.contains(&m.to_uppercase()))
                .map(|m| m.to_uppercase())
                .unwrap_or_else(|| "GET".to_string());
            return Some((method, "/".to_string()));
        }
    }

    None
}

/// Extract the first quoted string argument from a decorator like `@app.get("/users/{id}")`.
fn extract_first_string_arg(attr: &str) -> Option<String> {
    // Find first quoted string: either "..." or '...'
    let bytes = attr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            if i < bytes.len() {
                return Some(String::from_utf8_lossy(&bytes[start..i]).to_string());
            }
        }
        i += 1;
    }
    None
}

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Registers new modules (candidate, compact_calls, evidence,
//   lookup, scope, text_search) and additional test modules.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Domain layer — transport-agnostic business logic.
//!
//! This module contains the core domain operations shared by both the LSP
//! and MCP transports. Functions here know nothing about JSON-RPC, tower-lsp,
//! or MCP protocol types.

pub(crate) mod ai_context;
pub(crate) mod call_graph;
pub(crate) mod callers;
pub(crate) mod candidate;
pub(crate) mod circular_deps;
pub(crate) mod compact_calls;
pub(crate) mod complexity;
pub(crate) mod curated_context;
pub(crate) mod dead_imports;
pub(crate) mod dependency_graph;
pub(crate) mod edit_context;
pub(crate) mod error_search;
pub(crate) mod evidence;
pub(crate) mod hot_paths;
pub(crate) mod impact;
pub(crate) mod lookup;
pub(crate) mod module_summary;
pub(crate) mod node_props;
pub(crate) mod node_resolution;
pub(crate) mod pattern_search;
pub(crate) mod related_tests;
pub(crate) mod scope;
pub(crate) mod source_code;
pub(crate) mod symbol_info;
pub(crate) mod text_search;
pub(crate) mod unused_code;

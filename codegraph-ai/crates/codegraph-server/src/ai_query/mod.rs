// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Registers new submodules (similarity, coverage, lexical files,
//   embedding cache, embed children), re-exports name_words and GrepFile, and adds an explore deadline task-local.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! AI Agent Query Engine
//!
//! This module implements fast, composable query primitives for AI agents
//! to explore codebases. The design optimizes for:
//!
//! - **Speed**: Sub-10ms queries for simple operations, sub-20ms for graph traversals
//! - **Composition**: AI agents chain 5-10 queries per user question
//! - **Rich metadata**: Structural information over similarity scores
//! - **Explainability**: Clear reasons for why results match

mod engine;
mod similarity;
mod primitives;
mod text_index;
mod coverage;
mod lexical_files;
pub use lexical_files::GrepFile;

pub use engine::QueryEngine;
pub use primitives::*;
pub use text_index::{Posting, TextIndex, TextIndexBuilder};
pub(crate) use text_index::name_words;

mod embedding_cache;
mod embed_children;

// one ingress deadline inherited by every Explore stage.
tokio::task_local! { pub(crate) static EXPLORE_DEADLINE: std::time::Instant; }

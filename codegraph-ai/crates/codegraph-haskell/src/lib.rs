// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with model and ts_haskell modules.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Haskell parser for CodeGraph

mod extractor;
mod mapper;
mod model;
mod parser_impl;
mod ts_haskell;

pub use parser_impl::HaskellParser;

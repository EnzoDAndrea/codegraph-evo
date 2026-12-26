// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a model module and removes the visitor module.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Elixir parser for CodeGraph

mod extractor;
mod mapper;
mod model;
mod parser_impl;

pub use parser_impl::ElixirParser;

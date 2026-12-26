// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds model and package modules, makes ts_r public and removes
//   the visitor module.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! R parser for CodeGraph

mod extractor;
mod mapper;
pub mod model;
pub mod package;
mod parser_impl;
pub mod ts_r;

pub use parser_impl::RParser;

// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with public base_exports, model and
//   syntax modules.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Julia parser for CodeGraph

pub mod base_exports;
mod extractor;
mod mapper;
pub mod model;
mod parser_impl;
pub mod syntax;

pub use parser_impl::JuliaParser;

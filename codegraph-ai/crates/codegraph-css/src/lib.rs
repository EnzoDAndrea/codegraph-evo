// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Updates the unit test to look for a style_rule node in the
//   graph instead of a FileInfo function.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! CSS parser for CodeGraph

mod extractor;
mod mapper;
mod parser_impl;
mod visitor;

pub use parser_impl::CssParser;

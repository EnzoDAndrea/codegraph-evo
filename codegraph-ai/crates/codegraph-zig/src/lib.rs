// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the ts_zig and visitor modules with public model and
//   parse modules.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Zig parser for CodeGraph

mod extractor;
mod mapper;
mod parser_impl;
pub mod model;
pub mod parse;

pub use parser_impl::ZigParser;

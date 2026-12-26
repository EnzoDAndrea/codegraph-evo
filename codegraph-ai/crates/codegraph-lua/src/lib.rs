// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with a public model module.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Lua parser for CodeGraph

mod extractor;
mod mapper;
pub mod model;
mod parser_impl;

pub use parser_impl::LuaParser;

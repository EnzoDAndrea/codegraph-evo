// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the visitor module with lexer, model and receivers
//   modules.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Groovy parser for CodeGraph

mod extractor;
mod lexer;
mod mapper;
pub mod model;
mod parser_impl;
mod receivers;

pub use parser_impl::GroovyParser;

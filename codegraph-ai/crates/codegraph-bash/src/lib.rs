// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds the evidence module.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Bash/Shell parser for CodeGraph

mod extractor;
mod evidence;
mod mapper;
mod parser_impl;
mod visitor;

pub use parser_impl::BashParser;

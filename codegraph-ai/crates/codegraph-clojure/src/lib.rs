// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds imports, evidence and platform modules.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Clojure parser for CodeGraph

mod extractor;
mod imports;
mod evidence;
mod mapper;
mod parser_impl;
pub mod platform;
mod visitor;

pub use parser_impl::ClojureParser;

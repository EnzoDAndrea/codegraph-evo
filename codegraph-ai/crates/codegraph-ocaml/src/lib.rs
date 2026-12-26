// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds model and ts_ocaml modules, removes the visitor module and
//   re-exports unit_name.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! OCaml parser for CodeGraph

mod extractor;
mod mapper;
pub mod model;
mod parser_impl;
pub mod ts_ocaml;

pub use extractor::unit_name;

pub use parser_impl::OcamlParser;

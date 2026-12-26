// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Replaces the ts_tcl and visitor modules with new model and
//   public parse modules, and notes native Tcl 8.6 parsing in the crate docs.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Tcl/SDC/UPF parser for CodeGraph
//!
//! This crate provides Tcl language support for the CodeGraph code analysis tool.
//! It parses standard Tcl constructs (procedures, namespaces, imports) and
//! additionally classifies EDA/VLSI commands (SDC constraints, design file
//! reads/writes, Synopsys tool flow commands, OpenROAD patterns).
//!
//! Supported file extensions: `.tcl`, `.sdc`, `.upf`. Scripts are parsed natively as Tcl 8.6
//! parses them.
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod eda;
mod extractor;
mod mapper;
mod model;
pub mod parse;
mod parser_impl;
mod sdc;

pub use parser_impl::TclParser;

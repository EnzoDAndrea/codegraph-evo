// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds reference_format, reserved and structure modules, drops
//   the visitor module and keeps the vendored grammar unused; updates the crate doc.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! COBOL parser for CodeGraph
//!
//! This crate provides COBOL language support for the CodeGraph code analysis tool.
//! It extracts programs, sections, paragraphs, out-of-line PERFORMs, CALLs and COPY
//! statements from a reference-format scanner that follows the compiler's sentence rules
//!
//! Supported file extensions: `.cob`, `.cbl`, `.cobol`, `.cpy`
//!
//! **Author:** Andrey Vasilevsky \<anvanster@gmail.com\>
//! **License:** Apache-2.0
//! **Repository:** <https://github.com/anvanster/codegraph>

mod extractor;
mod mapper;
mod parser_impl;
mod reference_format;
mod reserved;
mod structure;
// The vendored tree-sitter-cobol grammar is kept but no longer drives extraction: its
// ERROR recovery dropped paragraphs and calls.
#[allow(dead_code)]
mod ts_cobol;

pub use parser_impl::CobolParser;

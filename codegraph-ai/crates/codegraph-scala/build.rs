// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the vendored tree-sitter-scala grammar (0.26.3 with local changes) with its
//! external scanner.

fn main() {
    let src = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is required")).join("grammar/src");
    let parser_c = src.join("parser.c");
    assert!(parser_c.exists(), "Scala parser.c not found at {:?}; import the grammar sources first", parser_c);
    cc::Build::new().std("c11").include(&src).file(&parser_c).file(src.join("scanner.c")).warnings(false).compile("tree_sitter_scala");
    // cc's rerun-if-env-changed disables Cargo's default rerun.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", src.display());
}

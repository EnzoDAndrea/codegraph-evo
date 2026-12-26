// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Compiles the Perl grammar and its scanner from the grammar/src
//   directory instead of the previously vendored tree-sitter-perl-src files.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the vendored tree-sitter-perl grammar (2.0.0) with its external
//! scanner.

fn main() {
    let src = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is required")).join("grammar/src");
    let parser_c = src.join("parser.c");
    assert!(parser_c.exists(), "Perl parser.c not found at {:?}; import the grammar sources first", parser_c);
    cc::Build::new().std("c11").include(&src).file(&parser_c).file(src.join("scanner.c")).warnings(false).compile("tree_sitter_perl");
    // cc's rerun-if-env-changed disables Cargo's default rerun.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", src.display());
}

// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the vendored tree-sitter-ocaml grammars (implementation and
//! interface) with their external scanners.

fn main() {
    let grammar = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is required")).join("grammar");
    let mut build = cc::Build::new();
    build.std("c11").warnings(false);
    for name in ["ocaml", "interface"] {
        let src = grammar.join("grammars").join(name).join("src");
        let parser_c = src.join("parser.c");
        assert!(parser_c.exists(), "OCaml parser.c not found at {:?}; import the grammar sources first", parser_c);
        build.file(&parser_c).file(src.join("scanner.c")).include(&src);
        // cc's rerun-if-env-changed disables Cargo's default rerun.
        println!("cargo:rerun-if-changed={}", src.display());
    }
    build.compile("tree_sitter_ocaml");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", grammar.join("common").display());
}

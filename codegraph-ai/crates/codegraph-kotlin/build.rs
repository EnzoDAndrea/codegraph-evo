// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Compiles the Kotlin parser.c and scanner.c from a local
//   grammar/src directory instead of locating tree-sitter-kotlin in the Cargo registry.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

fn main() {
    let kotlin_src = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is required"),
    )
    .join("grammar/src");

    let parser_c = kotlin_src.join("parser.c");
    assert!(
        parser_c.exists(),
        "Local Kotlin parser.c not found at {:?}; import the grammar sources first",
        parser_c
    );

    let mut build = cc::Build::new();
    build.file(&parser_c).include(&kotlin_src).warnings(false);

    let scanner_c = kotlin_src.join("scanner.c");
    assert!(scanner_c.exists(), "Local Kotlin scanner.c not found at {:?}", scanner_c);
    build.file(&scanner_c);
    build.compile("tree_sitter_kotlin");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", kotlin_src.display());
}

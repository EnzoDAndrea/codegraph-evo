// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

fn main() {
    let objc_src = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is required"),
    )
    .join("grammar/src");

    let parser_c = objc_src.join("parser.c");
    assert!(
        parser_c.exists(),
        "Local Objective-C parser.c not found at {:?}; import the grammar sources first",
        parser_c
    );

    let mut build = cc::Build::new();
    build.file(&parser_c).include(&objc_src).warnings(false);
    build.compile("tree_sitter_objc");

    // cc's rerun-if-env-changed disables Cargo's default rerun.
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", objc_src.display());
}

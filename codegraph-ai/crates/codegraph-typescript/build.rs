// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// compile the reviewed local grammar; never generate
// or download grammar sources during a build.
fn main() {
    let root =
        std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("grammar");
    for dialect in [
        "typescript",
        "tsx",
        "typescript_expression",
        "html",
        "vue",
        "svelte",
        "angular",
    ] {
        let source = root.join(dialect).join("src");
        cc::Build::new()
            .file(source.join("parser.c"))
            .file(source.join("scanner.c"))
            .include(&source)
            .warnings(false)
            .compile(&format!("codegraph_tree_sitter_{dialect}"));
    }
    println!("cargo:rerun-if-changed=grammar");
    println!("cargo:rerun-if-changed=build.rs");
}

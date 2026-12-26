# Direct grammar changes

See.md in the enclosing repository.

Vendored tree-sitter-rust 0.24.2 (crates.io, sha256 439e577d…, MIT); the package
grammar.js, scanner.c and parser.c are byte-identical to upstream tag v0.24.2
(77a3747, = master at vendoring). UPSTREAM.json records the original file hashes.

`struct_pattern` accepts outer attributes before each field
pattern and `..` (`let S { #[cfg(x)] a, .. } = v;`), as the Rust Reference allows
(StructPatternField: OuterAttribute*). Upstream master also lacks it. Found on the
original clash-verge-rev 7965711 src-tauri/src/enhance/mod.rs, which was dropped
entirely as a syntax error.

`break_expression` mirrors `return_expression`: a value always
binds to `break` and the bare form has prec(-1), so `break (a, b)` / `break 'l (x)`
are no longer parsed as a call of `break`.

Generated with tree-sitter 0.25.10, ABI 15; two independent generations give the
same parser.c. Official unchanged corpus (tag v0.24.2) vendored under test/corpus:
151/151 PASS with the original and with the changed grammar. Original source bytes
are never altered.

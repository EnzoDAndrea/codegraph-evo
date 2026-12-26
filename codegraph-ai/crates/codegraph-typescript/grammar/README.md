# Local TypeScript and TSX grammar

Sources and MIT licenses are
included here; archives, versions and checksums are pinned in `upstream.json`.
The JavaScript base is needed only for regeneration. Runtime builds compile
the versioned parser C and scanner sources with `cc`; they do not run Node,
download grammars, consult the Cargo registry for grammar source, or generate C.

With Node and tree-sitter-cli **0.25.10**, regenerate the two dialects from
their respective directories:

```sh
cd typescript
tree-sitter generate --abi 14
cd ../tsx
tree-sitter generate --abi 14
```

Commit grammar sources, generated C/JSON/headers, provenance and updated
engine override checksums together. Test AST errors, IR/graph relationships
and invalid-syntax controls for both dialects. Type-only references never
execute; the Rust visitor skips type syntax when collecting runtime calls.
The original source remains the input to the parser and all locations.

embeds locally vendored HTML, Vue, Svelte and Angular grammars. Exact
upstream commits, original hashes and local file hashes are in upstream.json.
Angular adds structural local declaration tails and postfix non-null assertions
required by original application sources. The typescript_expression dialect
changes only the program root to an expression; included_ranges retain the
original source bytes without wrappers. All generated C is checked in; runtime
and image builds never install Node or execute application code. Acceptance
and limitations:

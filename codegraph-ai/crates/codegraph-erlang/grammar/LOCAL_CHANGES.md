# Local changes to the vendored tree-sitter-erlang 0.15.0 grammar

Source: crates.io package tree-sitter-erlang 0.15.0
(WhatsApp/tree-sitter-erlang a260cb6), hashes in UPSTREAM.json. grammar.js is the package's grammar.js with
py applied; src/ is generated with tree-sitter 0.25.10
`tree-sitter generate --abi 14` (two generations give the same parser.c). Before the changes the regenerated parser gave
the same trees as the package's parser.c on 6937 local Erlang files (erlang/otp 81cad94, ejabberd dcd6578, emqx 4092b68).

- a backslash in a quoted sigil only starts an escape (`~"\\\\"` ends at its quote);
- verbatim sigils (`~S`, `~B`) have no escapes;
- `-module foo.` and the parameterized `-module(pmod, [Props]).`;
- native records (OTP 29+): `-record #name{...}.`, remote record names `#mod:name{...}` (`mod:` is
  one immediate token, so `#name` followed by an atom on the next line recovers as before: leex templates);
- attributes with several arguments (`-import_record(mod, [a, b]).`);
- `-export [f/0].` without parentheses;
- adjacent strings and macros (`"~n" ?POST_SCRIPT`) are one concatenation (dynamic precedence 1)
  rather than a clause without separator followed by a macro form.
- Cargo.toml: dev-dependency tree-sitter 0.25 (the workspace runtime; two `links = "tree-sitter"` cannot coexist).

Tree identity on the 6937 files: no file from error-free to errors, 50 from errors to error-free, 9 more with fewer
errors, no error-free tree changed, no file with more errors; with 007 two error-free trees change
(pubkey_policy_tree_SUITE.erl, emqx emqx_mgmt_data_backup.erl), both the concatenation inside the clause.
Not covered (documented): a `-define` body that is not an expression (`-define(get_status,;get_status -> ...)`).

# Direct grammar changes

See.md in the enclosing repository.

The vendored sources come from tree-sitter-dockerfile-updated 0.2.0 (crates.io, MIT,
repository c-gamble/tree-sitter-dockerfile at 9bae81a7, whose grammar.js is
byte-identical to the package). UPSTREAM.json records the original package file hashes
and the upstream corpus hashes. The changes are reproducible from the original
grammar.js and src/scanner.c with
patch_grammar.py and patch_scanner.py.

Every change makes the grammar accept a form that BuildKit's reference parser
(moby/buildkit frontend/dockerfile/parser) accepts and that upstream turned into an
ERROR subtree, which swallowed the following instructions. Found by the BuildKit
oracle on docker-library/postgres, jessfraz/dockerfiles, docker/awesome-compose and the
BuildKit parser test files.

- legacy `ENV key value` takes the rest of the instruction as
  value (several words, blanks and/or line continuations between them). A bare
  continuation inside a word still joins it (`conti\` + `nue`).
- legacy `LABEL key value`, as for ENV.
- blanks after the last ADD/COPY path.
- several names in one ARG (`ARG A B=2 C`).
- a shell piece may start with `[` after the first piece
  (`echo "\e[5~"`); the first piece only when it cannot open a JSON array
  (`RUN [ -f x ] && ...`).
- HEALTHCHECK with no argument, `CMD` without command, or
  another type word followed by the rest (`HEALTHCHECK CONNECT TCP 7000`).
- any escaped character in an unquoted string (`\g`, `\\`, `\$`).
- characters glued after a quoted ENV/LABEL/ARG value belong to
  the same word (`"a"b`, a dangling `'`).
- (scanner.c, external `_json_fallback`): a command that starts
  with `[` followed by `"` or `]` but is not a valid JSON string array (rest of the
  instruction, continuation lines joined) is the shell form, as in BuildKit
  parseMaybeJSON; a valid array still yields json_string_array.

(Numbers 008 and 009 were tried and withdrawn: upstream already handled those cases.)

The `# escape=` parser directive and a final line continuation with no following line
are handled by the crate before parsing, on a same-length
copy of the source.

Generated with tree-sitter 0.25.10, ABI 14 (as the original); two independent
generations give the same parser.c; tree_sitter/*.h are the headers of that generation.
Upstream corpus (test/corpus, 9bae81a7, unchanged) 113/113 PASS with the original and
with the changed grammar; b082_legacy_forms.txt adds 9 tests (122/122).
- an instruction BuildKit does not know (its parser dispatch
  falls back to `parseIgnore`; `instructions.Parse` rejects it later) is a logical line
  with its keyword and the rest, continuations included, below every known keyword.
  Found on mikeroyal/Self-Hosting-Guide 3eaf827 (a `.dockerfile` that starts with
  prose): the whole file was one ERROR. Corpus case added (123/123).
- a flag without value (`COPY --link`, `--parents`).
- an ARG name is any word up to `=` (BuildKit does not validate it).
- an empty value after `=` in ARG and LABEL (`ARG A=`); `label_pair` is
  right-associative. Corpus cases b153_bool_flag.txt and b154_empty_value.txt (125/125). It also handles, on the
  crate's same-length copy, comment lines inside line continuations (a blank continuation line) and a `#` that does
  not open a line (plain text), as BuildKit's parser.Parse; heredoc bodies untouched.

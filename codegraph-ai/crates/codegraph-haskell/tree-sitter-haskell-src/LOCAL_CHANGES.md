# Direct grammar changes

See.md in the enclosing repository.

Vendored tree-sitter-haskell 0.23.1 (crates.io, MIT). grammar.js, scanner.c, unicode.h
and parser.c of the package are byte-identical to tree-sitter/tree-sitter-haskell v0.23.1
(c30d812); the package omits the grammar/ sources, taken from that commit. UPSTREAM.json
records the original hashes.

the escaped character token `'\\[^ ]*'` extended to the last
apostrophe before a space (`char '\n')` followed by `spnl' ::` on a later line, or
`'\\':'-'`), swallowing code; it is now `'\\(.|[^'\s]+)'`: one character, an ASCII
escape name, `\^X` or a number, never spanning an apostrophe or white space.

`let` groups accepted only `decl`; they now accept `_local_decl`
(fixity declarations), as `where` groups already did and Haskell 2010 allows.

The changes are reproducible from the original sources with

Generated with tree-sitter 0.25.10 (`generate --abi 14`, the ABI of the package);
two generations of the changed grammar are identical. Upstream corpus (test/corpus,
c30d812, unchanged) 724/725 with the shipped parser, the regenerated original grammar
and the changed grammar: the one failure (`varsym: error: carrow`, an expected ERROR
tree) is the error recovery of the 0.25 runtime and is the same in all three. Two
tests added (test/corpus/b090.txt): 726/727.

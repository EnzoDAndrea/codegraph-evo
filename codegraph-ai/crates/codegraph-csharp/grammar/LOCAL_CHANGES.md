# Direct grammar changes


Pinned MIT0.23.5/commitcac6d5fb unchanged. Conditional access permitted as
lvalue with GLR conflict; conditional fluent-member chain preserves directives
and invocation suffix ASTs. Scanner and input bytes unchanged. CLI0.25.10/
ABI15, six generated artifacts independently reproduced byte for byte.
See.md in the enclosing repo.

# Direct grammar changes (2026-10-20)

md in the enclosing repo.

- C# 14 `extension(T x) { … }` blocks (`extension_declaration`, `receiver_parameter`,
  `extension_body`), directive at end of file without newline (scanner `_preproc_eof`),
  `#if`/`#else`/`#endif` inside initializers and around `try`.
- list pattern element `.. pattern` (`slice_pattern`; bare `..` unchanged) and the
  `#:` directive of .NET 10 file-based programs (`ignored_directive`, extra).
  Known residue: a slice whose subpattern starts with `[` or `(` (`[.. [1, 2]]`) is rejected.

CLI 0.25.10 / ABI 15; parser.c/grammar.json/node-types.json regenerated identically twice
(parser.c sha256 9f9acc7d…). Upstream corpus 168/168 before and after. Tree identity against
4409311 on 2232 local C# files (corpora, the 39 certified repositories, crate fixtures):
2198 identical, 26 error → none (all accepted by Roslyn), 7 corrected (AssetRipper `extension`
blocks previously read as constructors), 1 invalid file still rejected.

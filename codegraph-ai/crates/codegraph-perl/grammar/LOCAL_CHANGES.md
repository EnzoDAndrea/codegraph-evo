# Local changes to tree-sitter-perl master 775e75a

Requirements and acceptance tests in
md of the enclosing repository, found by the static
verification of Perl/perl5 cc3430e and LMS-Community/slimserver c85a3a8.

The base moved from the v2.0.0 release (50904961) to master 775e75a, which already fixes several constructs the
release rejects. upstream.json records the commit, the sha256 of every vendored file as it is upstream, the license,
and the generator. tree-sitter-cli 0.26.7, ABI 15 (node:22-trixie). Master's grammar.js regenerates its committed
src/grammar.json byte for byte. The local grammar.js regenerates the vendored parser.c, grammar.json and
node-types.json byte for byte.

## Constructs `perl -c` accepts that the grammar rejected

grammar.js, lib/primitives.js, lib/unicode_ranges.js (with unicode_ranges.pl) and src/scanner.c:

- Package names: segments that start with a digit (`Encode::KR::2022_KR`); `'` as the package separator after a
  sigil, `sub`, `->` and `format` (`$main'a`, `*isn't`, `$o->SUPER'method`).
- Contextual keywords lexed by the scanner only where perl reads them as keywords: `field`, `defer`, `given`/`when`/
  `default` (also with `CORE::`), and `any`/`all` (List::Util calls unless the keyword_any/keyword_all feature
  applies). A `method` declaration only when `{`, `:` or `;` follows. The sub sigil `&` and the glob sigil `*` only
  directly before a name, `$`, `{` or `::` (otherwise `&` and `*` are operators).
- Interpolation: `->` literal at the end of a string and after a subscripted interpolation (`"$type->"`), `->@*` and
  `->$#*` on subscripted interpolations, `@` and `->` fallbacks as single characters, `@'` literal, braces after an
  escape or a braced variable counted as nesting (`qr{ (\s{$leader}) }x`), `$^[`/`$^]` in regexps, `$` as a quote
  delimiter (`s$a$b$`), no POD inside quotes.
- Numbers: `0o` octal, `0x_` with underscores, hexadecimal/octal/binary floats with a `p` exponent, v-strings with
  `_`.
- Operators: `^^=`, `&.`, `|.`, `^.`, `~.` and their assignments, `!==`, `neu`; a spaced repetition count (`$x x2`)
  only where an operator is expected; `<<` is a heredoc only where one can start (`1<<index(…)`).
- Subroutines: a prototype before attributes, an empty attribute value (`:prototype( )`), empty signature
  elements and comments in signatures, the `(x)` prototype heuristic, `DESTROY`/`AUTOLOAD` blocks without `sub`,
  `true()`/`false()`/`END(…)` as calls.
- Statements: a label at the end of a block, a bare block with `continue`, `given`/`when`/`default` statements and
  postfix `when`, `for CORE::my`, `for \my $x`, `foreach my (\@a)`, `my($x => $y)`, `require;`, `goto;`,
  `CORE::__DATA__`, a userland `ok /re/` call, glob rules for punctuation globs (`*@`, `*+`, `*-{ARRAY}`, English.pm
  `*( ;`), `& {`.
- Regexp modifiers: `s///n`; `y\a\b\` with a backslash as the middle delimiter.

## `\&f => 1`

src/scanner.c: outside a string a backslash is the reference operator. The escape branch used to consume `\&` and
fall through, and the autoquote branch then emitted an `autoquoted_bareword` that began at the backslash. Now the
scanner returns there and `\&f` is lexed on its own (Template::Plugin::Wrap: `[ \&wrap_filter_factory => 1 ]`).

## Corpus

The vendored official corpus (test/corpus) passes 313/0. One expectation changed. `$$';` (test/corpus/variables),
which perl rejects ("Can't find string terminator"), stays an `ERROR` node, without the inner `UNEXPECTED '''`.

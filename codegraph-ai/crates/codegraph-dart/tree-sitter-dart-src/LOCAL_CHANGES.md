# Direct grammar changes

See.md in the enclosing repository.

Vendored tree-sitter-dart 0.2.0 (crates.io, MIT; grammar.js, scanner.c and parser.c
byte-identical to nielsenko/tree-sitter-dart b57d734, the release commit). It replaces
the previously vendored parser of the same fork at 00457d5 (no grammar.js, flat postfix
chains); 0.2.0 wraps calls and member accesses (call_expression, member_expression,
cascade_call_expression). UPSTREAM.json records the original package hashes.

the representation declaration of an extension type admits a
trailing comma (`extension type T._((int a) _r,)`), as Dart allows; it was the only
parse error on flutter dd45f0c (packages/flutter/lib/src/widgets/overlay.dart).

`typedef` is also a built-in identifier, so `typedef T =
Future<void> Function();` had a GLR reading as a top-level variable of type `typedef`
whose initializer calls `Function()`; the type alias now outranks it (dynamic
precedence), as in Dart where a type alias is the only reading.

a function type with a generic return type in an expression
context (`x as Future<int> Function()`, `N<P<R> Function(P<S> a)>.m()`) had a GLR
reading as relational expressions around a call of `Function`; the function type now
outranks it (dynamic precedence 2 over the call's 1).

Known limitation kept in the grammar and handled by the crate: an arrow function body
is closed before postfix selectors (`() => f(x)` parses as `(() => f)(x)`); a grammar
split of postfix operands caused widespread GLR regressions, so the crate applies the
selectors to the rightmost operand of the arrow body.

The changes are reproducible from the original grammar.js with

Generated with tree-sitter 0.25.10 (ABI 15, tree-sitter.json of the package);
regenerating the unchanged 0.2.0 grammar gives the shipped parser tables (only the
banner line differs); two generations of the changed grammar are identical. Upstream
corpus (test/corpus, b57d734, unchanged) 86/86 PASS with the original and the changed
grammar; three tests added (89/89).

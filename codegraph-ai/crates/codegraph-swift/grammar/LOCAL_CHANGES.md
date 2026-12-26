# Local changes to tree-sitter-swift 0.7.4

Source: tag `0.7.4`
(`grammar.js`) and `0.7.4-with-generated-files` (generated `src/`), hashes in
`UPSTREAM.json`. The unmodified `grammar.js` regenerates the published `src/` byte for byte
with tree-sitter-cli 0.23.0; the local `src/` is regenerated from the local `grammar.js` with
the same CLI. Every change is marked `codegraph` in `grammar.js`.

1. condition sequences accept case bindings (`guard case 0...max = x`, range
   patterns and other binding patterns), with explicit GLR conflicts (carried over from the
   0.7.1 vendoring, where it was applied to `grammar.json`).
2. the empty tuple `()` is a value (`.success(())`,
   `Result(value: (), error: e)`); 0.7.4 required one element.
3. `#error`/`#warning`/`#sourceLocation` among the members of a
   class, enum or protocol body (0.7.4 accepted them only as statements).

The upstream corpus passes 304/304 before and after; 0 ERROR/MISSING on the 101 Swift files
of Alamofire bda9ed5.
4. a global function declaration without a body and without a where
   clause (`@_silgen_name` declarations, accepted by `swiftc -parse`), with lower dynamic
   precedence than `function_declaration` (a where clause, which accepts a trailing comma, keeps
   the regular declaration); and the body of a
   one-line bare regex literal accepts `\x` escapes, also `\/` (SE-354; no leading or trailing
   space). Found on ghostty b58ef1d (macOS `Dock.swift`, `CGS.swift`, `Ghostty.Shell.swift`).
   Regenerated with tree-sitter-cli 0.23.0 (the unmodified grammar regenerates byte-identical);
   upstream corpus 296/296 before and after. Trees of 39061 local Swift files: 38551 identical,
   245 error -> none, 264 still with errors (all in swiftlang/swift tests), 1 none -> error
   (`rdar95772803.swift`, rejected by `swiftc -parse` in Swift 5 and 6).
5. `prefix`, `infix` and `postfix` are contextual keywords: identifiers
   wherever an identifier is valid (`var path: String { prefix + name }`, accepted by `swiftc -parse`),
   with an explicit GLR conflict against `function_modifier`, so `prefix func`/`prefix operator` keep
   their keyword. Found on willfaust/Madeira 279fd0f (`MadeiraDock.swift`, `SteamCloud.swift`).
   Regenerated with tree-sitter-cli 0.23.0 (twice, byte-identical); upstream corpus 296/296. Trees of
   38756 local Swift files: 38743 identical, 2 error -> none (the Madeira files), 3 valid cmux files
   corrected (`xs.flatMap { prefix in … }` was a type constructor, now a call with a trailing
   closure), 8 still with errors (swiftlang/swift tests).
6. `try`/`try?`/`try!` in the collection of a `for-in` (`for try await line in try
   fileHandle.bytes.lines {`, accepted by Swift 6.4.1) opens no trailing closure: `for_statement_try` (aliased
   `try_expression`) undoes the call special-casing as `for_statement_await` does for `await`. Found on
   apple/swift-argument-parser efd239f (`Examples/count-lines/CountLines.swift`). Regenerated with tree-sitter-cli 0.23.0
   (HEAD byte-identical first, the new grammar twice byte-identical; node-types.json unchanged); upstream corpus 296/296.
   Trees of 47752 local Swift files: 47745 identical, 6 error -> none, 1 changed still with errors from another
   construct.
7. recent constructs compiled by Swift 6.4.1 and rejected by 0.7.4 (also by master), found on
   apple/swift-nio 108daca: platform functions in `#if` conditions (`_runtime(…)`, `hasFeature(…)`, …); local
   `nonisolated(unsafe)` (one token); `@_lifetime(self: …)`, `@_lifetime(borrow …)`, `@_specialize(where …)`; a bare regex
   starting with `/^` (scanner.c: an operator starting with `/` whose line goes on to a `/` after a non-blank yields to
   the regex token); an `associatedtype` where clause continued after `,` and a newline (no trailing comma there); `case
   .x():`, `case (m + 1)...k:`, `case .min..<0:`; `-> sending R` in function types; `(@convention(c) (…) -> …).self`
   (with the member only); `#if` before the first case (with the implicit semicolon after the condition); only
   `@unknown` (one token) may precede `case`/`default` (any modifier made `prefix = p` or `@Sendable func` start a new
   case); `fallthrough` no keyword (an identifier statement, as the upstream corpus expects, also inside `#if`); `#if`
   among the attributes of a declaration; `typealias … where …`; `borrowing get` / `consuming get`; the enum payload label
   `_` alone (`case vsock(_: VsockAddress)`). Regenerated with
   tree-sitter-cli 0.23.0 (twice, byte-identical); upstream corpus 295/296 (documented `@unknown` shape); tree identity in
8. `await`/`try`/`unsafe` before a value that is not a call in a condition opens no
   trailing closure (`for _ in 0..<200 where await completion.result == nil {`, `if await x.ok {`, `while try x.ok {`,
   `if let v = await x.v {`, `if case .some(let v) = await x.v {`; accepted by Swift 6.4.1, rejected by 0.7.4 and by
   master 9e3b87f): the `if`/`guard`/`while` conditions, the value of their `let` bindings and of `_if_case_binding`, and
   the `where` clause of a `for-in` (`for_statement_where`, aliased `where_clause`) use `_for_statement_collection`, the
   undoing of the call special-casing; the `case` form of `_if_let_binding` keeps a plain value, so that the
   `_if_case_binding` still builds the tree of `if case var .x(p) = try await f() {`; `for_statement_await` /
   `for_statement_unsafe` give their operand the `expr` field of the real expressions. Found on manaflow-ai/cmux
   (`SimulatorAccessibilityRequestSchedulingTests.swift:120/154`). Regenerated with tree-sitter-cli 0.23.0 (HEAD
   byte-identical first, the new grammar twice byte-identical); upstream corpus 295/296 (the documented `@unknown`
   shape, unchanged). Trees of 46719 local Swift files: 46526 identical, 113 error -> none (all with such a condition), 0
   none -> error, 13 valid trees changed only by the `expr` field of `for x in await/unsafe …`, 67 still with errors from
   other constructs; not covered: `if a && await b.c {` (the `await` inside a binary operand) and `consume`/`copy` in a
   condition.

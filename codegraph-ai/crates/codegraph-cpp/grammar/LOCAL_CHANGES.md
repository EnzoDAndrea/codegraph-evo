# Local changes to the vendored tree-sitter-cpp 0.23.4 grammar

Earlier local changes (macro preservation, conditional constructors…) are marked in
grammar.js with their requirement. The parser is generated with tree-sitter 0.25.10 `--abi 14`
(`tree-sitter generate --abi 14`); generating twice gives identical parser.c/grammar.json/node-types.json.

## 2026-10-20

- `optional_parameter_declaration`: the default value is an expression or an initializer list
  (`void f(S s = {});`);
- `enum_specifier`: unnamed enum with a fixed underlying type (`enum : std::uint32_t { … }`);
- `type_qualifier`: the C list without `restrict` (C99 only; an identifier in C++), `__restrict__` kept;
- `constructor_or_destructor_definition`: the pure-specifier form carries dynamic precedence -2, so
  `f() = 0;` in a block is an assignment (function_declarator already has +1); `= default`/`= delete`
  unchanged.

Upstream corpus (v0.23.4 test/corpus): the same tests pass/fail before and after (the local grammar
already differs from upstream in 173 of 179). Tree identity on 42416 local C/C++ files: see

## 2026-10-20

- `preproc_conditional_if` (aliased `if_statement` in `_block_item`, dynamic precedence 1): `#if`/`#ifdef`/
  `#ifndef`, the head of an `if` (`if (cond)`), `#endif`, then the consequence statement and an optional else;
- `calling_convention_declarator` (and field/type variants, aliased `parenthesized_declarator`, dynamic
  precedence 4: with several pointer parameters the constructor-like reading of `std::int64_t(…)(…)` reaches 3):
  `(MACRO *name)` with a calling-convention macro (`macro_annotation`), only as the declarator of a function
  declarator (`std::int64_t (APS5_VABI *hash)(const char*);`), so a call such as `ASSERT(A & f(x));` is not read
  as a declaration; conflicts with `type_qualifier` declared.

Upstream corpus: same pass/fail before and after (6/173, timing warnings aside); `--abi 14` generation
reproducible. Tree identity on the 42416 local C/C++ files: no file from error-free to errors, 38 from errors
to error-free, 32 error-free trees changed (function-pointer parameters with a calling-convention macro, before
read as abstract declarators with a parameter of type MACRO), the others already with errors.

## 2026-10-20

- `_class_declaration_item`: `macro_annotation` before the name of a class/struct/union with a body (dynamic
  precedence 2): `class GFX_EXPORT Rect : public Base { … }`; the body is required, so `struct FOO_BAR baz;`
  stays a declaration of type `struct FOO_BAR`.

# Local changes to tree-sitter-php v0.25.1

upstream.json records the commit (58d5643), the sha256 of every vendored
file as it is upstream, the license and the generator: tree-sitter-cli 0.27.0 (the version upstream generates
with), ABI 15, node:22-trixie. The unmodified v0.25.1 grammar regenerates its committed php and php_only sources byte
for byte; the local grammar regenerates the vendored php sources byte for byte. php_only is not linked nor vendored.

## `$s{0}`

common/define-grammar.js `_variable_curly_subscript_expression` (alias subscript_expression): the `$s{0}` offset of
PHP <= 7.4 on a variable, offset, member or call, with `{` immediately after it (token.immediate), so that PHP 8.4
property hooks after a variable keep their `{`; parenthesized expressions and casts are not bases (`if ($a){` stays a
block). Carried over from the 0.24.2 base unchanged.

## The `<?=` echo tag

common/define-grammar.js `statement`: the list of expressions a `<?=` echo tag prints (`<?= _t('a'), ' ' ?>`, FreshRSS
app/install.php) is a statement (`_expression_list_statement`, a `sequence_expression` ended by `;` or `?>`, aliased
`expression_statement`); `<?=` stays the `php_tag` of upstream, so with one expression the tree is the one of the
unmodified grammar, and the expressions are statements of the enclosing function body (siblings of the
`text_interpolation`), not children of it. The base move from 0.24.2 to v0.25.1 brings upstream's fix of
heredoc/nowdoc closers followed by any non-name character (`SQL.PHP_EOL`, laravel
tests/Database/DatabaseSqliteSchemaStateTest.php).

## Corpus

The upstream `php` corpus of v0.25.1 gives 107/107 with the local grammar (tree-sitter test, 0.27.0); php_only is not
vendored.

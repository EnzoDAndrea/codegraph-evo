# Direct grammar change

See.md in the enclosing repository.

The pinned MIT grammar 0.25.1 accepts prefix heredoc commands with trailing
file redirects through _prefix_heredoc_redirect. Input bytes and scanner are
unchanged. Generated with tree-sitter 0.25.10, ABI 15; six generated files
were independently regenerated and compared byte for byte. UPSTREAM.json
records the original package file hashes, commit and license.

native parameter substring offsets accept simple expansions; '='
conditional comparisons share equality/glob precedence with '=='. The scanner
returns a final newline only for a physically consumed line continuation at
EOF in a valid newline context outside recovery. Original bytes unchanged.
Regenerated tree-sitter0.25.10/ABI15, direct sources, no patch application.

accept the valid <>
read/write file-redirection operator, preserving descriptor/destination AST
fields and original source bytes. Upstream master a06c2e44 also lacks this
operator. Official unchanged corpus is vendored under test/corpus with pin
and hashes in test/UPSTREAM_CORPUS.json (MIT). Three Rust regressions were
RED before this direct grammar fix; invalid-input and existing-redirection
controls were already GREEN. Generator tree-sitter0.25.10/ABI15 unchanged.

`number` accepts a
base prefix followed by a simple expansion (`$((10#$n))`), next to the existing
`${...}` and `$(...)` forms. Upstream master a06c2e44 (= pin) lacks it; open
upstream issue tree-sitter/tree-sitter-bash#351. Found on the original
affaan-m/ECC 76aaa77 skills/continuous-learning-v2/hooks/observe.sh (bash -n
PASS). Scanner and input bytes unchanged; tree-sitter 0.25.10 / ABI 15; old
and new grammar.js both regenerate byte-identical outputs; vendored official
corpus unchanged, 100/100 PASS.

`_expansion_body`
accepts a nested expansion as the operand (`${${x}:a:h}`) and parenthesized zsh
parameter flags before an optional name (`${(%):-%x}`, `${(f)x}`), followed by the
existing expansion operators. Bash parses the body of `${...}` only when expanding it,
so dual-shell scripts keep these forms in branches Bash never runs (`bash -n` PASS).
Found on flutter dd45f0c engine/src/flutter/tools/fuchsia/devshell/lib/vars.sh (BSD).
Trees of 217 other shell scripts (flutter, vulhub, ECC, starship, clash-verge-rev,
GTFOBins) are byte-identical; vendored corpus 100/100; scanner unchanged; tree-sitter
0.25.10 / ABI 15, parser.c/grammar.json/node-types.json regenerated identically twice.

`_expression`
accepts the escaped group `\( expression \)` (alias `parenthesized_expression`), the POSIX
test(1) grouping of `[`/`test` (`[ -z "$A" -o ! \( -d "$A" \) ]`, `bash -n` PASS). Upstream
master a06c2e44 (= pin) lacks it. Found on rundeck/rundeck bd19525
core/src/etc/bash_completion.sh (Apache-2.0). Scanner and input bytes unchanged; tree-sitter
0.25.10 / ABI 15, parser.c/grammar.json/node-types.json regenerated identically twice;
vendored corpus 100/100; trees of 914 of 915 local shell scripts (corpora) identical,
the changed one is the target file (ERROR -> none).

constructs accepted by `bash -n` 5.2.37 and rejected by the grammar, found on the 1403 local shell
scripts. Scanner: a `=~` word ends before an unbalanced `)` of a `[[ ( … ) ]]`
group (kejilion/sh bbda9e9 ir/kejilion.sh); an unquoted heredoc delimiter ends at a metacharacter
(`cat <<EOF; g`); an escaped `\(`/`\)` inside a case pattern is literal (`chore\(*|ci:*)`); inside
`${...}` a `)` after an expansion continues the operand word (`"${o:+ (set in $o)}"`). grammar.js:
`compound_statement` accepts a final subshell without terminator (`f() { ( g ) }`, apache/spark
bin/docker-image-tool.sh); `_heredoc_expression` accepts `&`/`;` with an optional statement after
the heredoc start (`python3 - <<'PY' &`, cmux tests); after flags or a nested expansion an
operator unknown to Bash (`${(@)A:#X}`, swift utils/find-overlay-dependencies.sh) is kept as a
`word` in the `expansion`. Upstream master a06c2e44 (= pin) lacks these. tree-sitter 0.25.10 /
ABI 15, parser.c/grammar.json/node-types.json regenerated identically twice (node 20 and 22);
vendored corpus 100/100; trees of 1383 of 1403 local shell scripts identical, the 20 changed go
from ERROR to none and pass `bash -n`; the 8 remaining error files are rejected by `bash -n`.

a newline skipped as
whitespace in GLR branches merged statements of different lines without an ERROR (also upstream).
`variable_assignments` and the redirects-only statement get dynamic precedence over a prefixed command
crossing the newline; `list` is neither a pipeline element nor a redirection body (`_redirect_body`,
inlined); `$((…))` is an arithmetic expansion in an unquoted heredoc body; `$(< file)` keeps its dedicated
form (dynamic precedence). Upstream corpus 99/100: the only difference is "C-style for statements", whose
expectation attaches `>&2` to the list `((i%9)) || printf " " >&2` instead of `printf` (contrary to bash).
2508 local shell scripts: 2250 identical trees; the 258 changed ones, compared with shfmt v3.10.0, have
command positions (31 better, 227 same) and redirect attachments (198 better, 59 same) never worse.
tree-sitter 0.25.10 / ABI 15, parser.c/grammar.json/node-types.json regenerated identically twice.

## 2026-10-21

- `_expansion_body`: a name continued by nested expansions (`${OMP_TEST_${n}}`, dynamic precedence -1): bash reads the
  body of `${...}` only when it expands it ("bad substitution" at run time), so `bash -n` accepts it;
- `if_statement` / `while_statement`: a condition ending with a subshell or `! (...)` needs no terminator before
  `then` / `do` (`if ! ([ -e x ]) then`).
Vendored corpus 99/100 as before (the documented C-style for deviation); tree identity on the 2508 local shell scripts:
no file from error-free to errors, 4 from errors to error-free, 11 more already with errors changed (the 3 with more
errors are escript files named .sh that `bash -n` rejects, and a zsh script). Not covered (documented): `{{ ... }}`
template lines (a `{{` word token broke 764 valid files in the trial).

## 2026-10-21

- scanner.c `expansion_word`: an escaped double quote belongs to the word (`${1:?usage: $0 \"<JQL>\" [n]}`); any other
  backslash still advances as one character. grammar.js and the generated parser are unchanged. Vendored corpus 99/100
  as before; 2535 local shell scripts: one file from errors to error-free (apache/groovy jira-search.sh), one error-free
  tree changed (the same construct in gan-harness.sh, fewer word pieces), no other change.

## 2026-10-22

- scanner.c `expansion_word`: a backslash quotes the character that follows, which belongs to the word with it
  (`${USER-\$(whoami)}`, Homebrew/brew cmd/update.sh, utils/lock.sh; `${X:-\}}`); the escaped double quote is one
  case of it; in the `VARIABLE_NAME` branch (tried first) a backslash where an expansion word is valid goes to
  `expansion_word` instead of being skipped. grammar.js and the generated parser are unchanged.

## 2026-10-21

- scanner.c: `((` opening two subshells (`((cmd) || true)`): with the parser able to start a subshell, bash's
  `parse_dparen`/`parse_arith_cmd` rule decides (matched pair up to the `)` closing the second parenthesis, quotes,
  backslashes, `$(`, backticks; arithmetic only when `)` follows); the first `(` is returned as the external `(` token.
  Also after the blanks skipped by the `VARIABLE_NAME` branch (command position after `;` or indentation).
- scanner.c: with a pending heredoc, the newline ending the command line is the external `\n` token (the internal
  lexer skipped it as whitespace when the body starts with `\`).
- grammar.js: in `redirected_statement` a here-string may follow a file or heredoc redirect (`cmd >f <<<x`); before
  any file redirect it stays part of the command.
- grammar.js: `_compound_condition` (was `_subshell_condition`): a condition of `if`/`elif`/`while`/`until`
  may end, without terminator, with a subshell, `{ …; }`, `case`, `if`, `for`/`while`, `[[ … ]]` or `(( … ))`, also
  negated; `negated_command` also negates compound commands (`! { …; };` was read as a command named `{`).
Vendored corpus 99/100 as before (the documented C-style for deviation, byte-identical diff); tree-sitter 0.25.10 / ABI 15,
HEAD regenerated byte-identically before the change; tree identity on 1347 local shell scripts (the 39 certified
checkouts, rocq, dune, Verilog corpora, docker-mailserver, kejilion/sh, koreader): 1331 identical, 7 from errors to
error-free (the fixed files), 0 from error-free to errors, the other changes are `! { … }` / `! (( … ))` now read as
negated compound commands (kejilion, ECC observer-loop.sh, rocq check-overlays.sh) and field labels in an
error region of starship.zsh.

## 2026-10-21

- grammar.js: `_extglob_blob` alternates quoted pieces (string, expansion, command substitution) and globs without
  limit (`*"Intel(R) C"*" Compiler"*)`, Perl/perl5 hints/linux.sh); upstream allowed one quoted piece.
- scanner.c: in the `a`b`` concatenation check, a backtick followed by blanks and `#` closes the substitution in
  progress (a comment holding a backtick follows: perl5 hints/epix.sh, svr4.sh); every other case unchanged.
Vendored corpus 99/100 as before; tree-sitter 0.25.10 / ABI 15, HEAD regenerated byte-identically before the change and
the new grammar twice identically; tree identity on 1798 local shell scripts: 1794 identical, the 3 fixed files from
errors to error-free, aix_3.sh (rejected by `bash -n`) keeps its error.

## 2026-10-22

- grammar.js: the word of `${var:-word}` (and `=`, `:=`, `+`, `:+`, `?`, `:?`), alone or in a concatenation, accepts an
  `arithmetic_expansion` (`${PORT:-$((52000 + ($$ % 10000)))}`, akitaonrails/ai-memory
  scripts/managed-workstream-acceptance.sh); `$((` was read as `$(` and a subshell, an ERROR or invented commands
  (`${A:-$((1 + 2))}` ran the command `1`). Upstream master also lacks it. tree-sitter 0.25.10 / ABI 15, HEAD regenerated
  byte-identically before the change and the new grammar twice identically (node-types.json unchanged); vendored corpus
  99/100 as before; scanner unchanged.

## 2026-10-22

- scanner.c: a special character (`@`, `*`, `?`, `-`) followed by a name character starts no variable name
  (`@prefix@/bin/fuse_dfs $@`, configure templates of macports/macports-ports); after an expansion an escaped blank
  continues the word (`$1\ *` in a case pattern); an unescaped backtick ends the word of an expansion
  (`${A:-`which $B | sed 's|x||'`}`). Grammar unchanged; vendored corpus 99/100 as before.

## 2026-10-22

- grammar.js: the offset and the length of `${x:offset:length}` accept a name with a postfix `++`/`--`
  (`postfix_expression`, `${SPINNER_CHARS:SPINNER_INDEX++:1}`, ruvnet/ruflo scripts/install.sh). tree-sitter 0.25.10 /
  ABI 15, HEAD regenerated byte-identically before the change and the new grammar twice identically (node-types.json:
  `postfix_expression` among the expansion children); vendored corpus 99/100 as before; scanner unchanged by.

## 2026-10-22

- scanner.c: a `$` before a character that starts no expansion (`/ \ . , : % + = ^ ~ ; | & < >`) is a literal `$`
  (`case $1 in \\*wsl$\\*)`, `//wsl$/*)`, erlang/otp erts/etc/win32/wsl_tools); upstream allowed it only before a blank,
  the end or `"`. `$$` (the PID) makes the external scan give up, so that a second call of the same scan does not
  start from the second `$` (it read `w$$.bat` as text: tree identity, erlang/otp cygwin_tools). Grammar unchanged;
  vendored corpus 99/100 as before.

## 2026-10-22, withdrawn

- A `{{` word as command name (Jinja templates) was tried and withdrawn: even limited to command names the token made
  `A=1` followed by a `{ … }` block a command `{` (tree identity, ruflo plugins/ruflo-browser/scripts/replay-spike.sh),
  as already found for `{{` as a word. Grammar back to the rule for command names.

## 2026-10-22

- grammar.js: the offset of `${x:offset:length}` accepts `-` before an expansion or a name (`unary_expression`,
  `${path: -${end_len}}`, OpenROAD etc/DependencyInstaller.sh); ` -n` was a binary expression with an empty number,
  now a unary expression. The length is unchanged (a unary minus there conflicts with the optional expansion the
  grammar already allows; not observed). tree-sitter 0.25.10 / ABI 15, the new grammar twice identically; vendored
  corpus 99/100 as before.

## 2026-10-30

Constructs accepted by `bash -n` 5.2.37 and rejected or misread by the grammar, found by the graph regression on
extensionless scripts recognized by their shebang (gradlew, perl5 Configure, ejabberd install-sh, nextflow, lein, ...).
- grammar.js: `for name do` without `in` and without a terminator; `[` opens a test command only as a word of its own
  (followed by a blank or a newline: `|[2]` is the glob word `[2]`); empty command substitutions (`$()`, a backquote
  pair, also with blanks or newlines only); no separate final `$` in `concatenation` (the same token as a simple
  expansion's `$`: `${R[$m:$t]}` failed and `A=$x/$y/z` made `y/z` an invented command; a final literal `$` is the
  scanner's bare dollar); the empty backquote pair joining two pieces is immediate and empty or holds a newline (the
  blank-only pair joined `` `a` `b` `` into one substitution); the right side of `=~` accepts regex pieces and strings
  joined without blanks (`(^|:)"$(dirname $1)"(:|$)`, aliased `concatenation`).
- scanner.c: a test operator ends before a line continuation (`-o\<newline>`); a `$` before `)` is literal; inside a
  test a `(` right after a word is a concatenation (the regex group of `"b"(x)`); the earlier check: a backquote followed by
  the end of the line closes the substitution in progress; a regex word without blanks ends at an unquoted backquote
  (as at `$(`) and before a double-quoted string holding a command substitution; a case glob `*)` may be followed by
  `;` (`*"x"*);;`).
Upstream master also lacks these. tree-sitter 0.25.10 / ABI 15, HEAD regenerated byte-identically before the change and
the new grammar twice identically; vendored corpus 99/100 as before; tree identity on the 3213 Bash scripts of the 117
checkouts: 22 from errors to error-free, none from error-free to errors, 111 changed error-free trees
reviewed.

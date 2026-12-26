# Benchmarks

What CodeGraph Evo was asked, on real repositories, and how it answered. Every repository is public and pinned to a
commit.

| Test | Asked | Result | Measured |
|---|---|---|---|
| [Common questions](#1-common-questions) | 1,043 questions, 39 languages | **1,040 complete answers** | 3 November 2026 |
| [Call graph](#2-call-graph) | 30,205 links between functions, 5 languages | **30,148 found, 0 wrong** | 26 December 2026 |

These are results of development tests: read [the limits](#limits) before drawing conclusions.

## 1. Common questions

The questions were written before the test, each with the answer expected from the source code. An answer is **complete**
when nothing expected is missing. The same questions had been asked to earlier versions, and the defects they showed were
fixed: this is the result after those fixes. One example for each kind, with the query sent to the MCP server:

| Question | Query | What a complete answer holds | Complete |
|---|---|---|---|
| Where is `CloseNotify` defined? | `codegraph_symbol_search` `{"query": "CloseNotify"}` | the definition is in the answer | **313 of 313** |
| Where is the `Use` method of `Engine`? | `codegraph_symbol_search` `{"query": "Engine.Use"}` | the right definition, not one with the same name | **64 of 64** |
| Which function is about "test render ascii json"? | `codegraph_symbol_search` `{"query": "test render ascii json"}` | finds `TestRenderAsciiJSON`, without knowing its spelling | **68 of 68** |
| Which declarations are called `create_app`? | `codegraph_symbol_search` `{"query": "create_app", "symbolType": "any"}` | all of them (12 in flask) | **49 of 49** |
| Is there a symbol that does not exist? | `codegraph_symbol_search` `{"query": "zzqB286NoSuchSymbol"}` | no result, nothing invented | **39 of 39** |
| Where does the text `resp body should match` appear? | `codegraph_search_text` `{"pattern": "resp body should match", "mode": "literal"}` | every occurrence (5 in gin) | **78 of 78** |
| Who calls `_copy_environ`? | `codegraph_get_callers` `{"nodeId": "…", "depth": 1}` | every call site, proven or possible (4 in flask) | **100 of 102** |
| Which files are affected if I rename `test_client`? | `codegraph_analyze_impact` `{"uri": "…", "line": …, "changeType": "rename"}` | every file that uses it | **164 of 165** |
| And the files affected indirectly, if I modify `isExcludedByExposeAnnotation`? | `codegraph_analyze_impact` `{"uri": "…", "line": …, "changeType": "modify"}` | also the files one step further | **32 of 32** |
| What extends or implements `SessionInterface`? | `codegraph_traverse_graph` `{"startNodeId": "…", "direction": "incoming", "edgeTypes": ["extends", "implements"]}` | the direct subtypes | **59 of 59** |
| Which files import `java.text.SimpleDateFormat`? | `codegraph_find_by_imports` `{"moduleName": "java.text.SimpleDateFormat", "matchMode": "exact"}` | every file (8 in gson) | **74 of 74** |

`nodeId` is the identifier that `codegraph_symbol_search` returns: these questions take two queries.

- **Search by words**: the function was the first result in 64 cases of 68, and always in the first six.
- **Callers**: the answers separate proven calls from possible ones, and both count here. Of 787 expected call sites, 775
  were listed, 297 of them as proven. The engine has changed since: the [call graph](#2-call-graph) test, more recent,
  counts proven links only.
- **The 3 incomplete answers**: one was a real defect (callers of `isGeneric`, in Zig: 2 call sites of 13). In the other
  two (`getAnnotations` in gson, `Clear` in Polly) the expected answer was wrong: it counted a method with the same name
  in another class.
- **Corrected questions**: in some cases the expected answer was found to be wrong and was corrected, with a test that
  proves it.

### Results by language

| Language | Repository | Commit | Complete answers |
|---|---|---|---|
| Bash | [nvm-sh/nvm](https://github.com/nvm-sh/nvm) | `e7805352` | 21 of 21 |
| C | [Genymobile/scrcpy](https://github.com/Genymobile/scrcpy) | `a60891ae` | 26 of 26 |
| Clojure | [metosin/reitit](https://github.com/metosin/reitit) | `166061dc` | 25 of 25 |
| COBOL | [meyfa/CobolCraft](https://github.com/meyfa/CobolCraft) | `e8c420df` | 22 of 22 |
| C++ | [fmtlib/fmt](https://github.com/fmtlib/fmt) | `f87a75e1` | 29 of 29 |
| C# | [App-vNext/Polly](https://github.com/App-vNext/Polly) | `87a2e4a0` | 29 of 30 |
| CSS | [animate-css/animate.css](https://github.com/animate-css/animate.css) | `3f8ab233` | 23 of 23 |
| Dart | [ImranR98/Obtainium](https://github.com/ImranR98/Obtainium) | `fcd1807c` | 30 of 30 |
| Dockerfile | [docker/awesome-compose](https://github.com/docker/awesome-compose) | `30f4b7f6` | 26 of 26 |
| Elixir | [phoenixframework/phoenix](https://github.com/phoenixframework/phoenix) | `e36472d9` | 25 of 25 |
| Elm | [azimuttapp/azimutt](https://github.com/azimuttapp/azimutt) | `3f79c297` | 24 of 24 |
| Erlang | [processone/ejabberd](https://github.com/processone/ejabberd) | `5b0583ba` | 23 of 23 |
| Fortran | [grimme-lab/xtb](https://github.com/grimme-lab/xtb) | `3a46d03d` | 28 of 28 |
| Go | [gin-gonic/gin](https://github.com/gin-gonic/gin) | `0f09c3a9` | 26 of 26 |
| Groovy | [nextflow-io/nextflow](https://github.com/nextflow-io/nextflow) | `62572100` | 30 of 30 |
| Haskell | [haskell/aeson](https://github.com/haskell/aeson) | `1dd465c1` | 24 of 24 |
| HCL (Terraform) | [terraform-aws-modules/terraform-aws-eks](https://github.com/terraform-aws-modules/terraform-aws-eks) | `91b8a8d9` | 34 of 34 |
| Java | [google/gson](https://github.com/google/gson) | `57731049` | 27 of 28 |
| JavaScript | [expressjs/express](https://github.com/expressjs/express) | `1c6f1b0f` | 24 of 24 |
| Julia | [timholy/Revise.jl](https://github.com/timholy/Revise.jl) | `3abb43f1` | 24 of 24 |
| Kotlin | [square/kotlinpoet](https://github.com/square/kotlinpoet) | `38990a0b` | 28 of 28 |
| Lua | [AndyHazz/bookshelf.koplugin](https://github.com/AndyHazz/bookshelf.koplugin) | `c37580a1` | 24 of 24 |
| Objective-C | [SDWebImage/SDWebImage](https://github.com/SDWebImage/SDWebImage) | `c3ad5e1a` | 32 of 32 |
| OCaml | [ocsigen/lwt](https://github.com/ocsigen/lwt) | `6942660c` | 25 of 25 |
| Perl | [mojolicious/mojo](https://github.com/mojolicious/mojo) | `60624d15` | 26 of 26 |
| PHP | [slimphp/Slim](https://github.com/slimphp/Slim) | `3675bf6b` | 26 of 26 |
| Python | [pallets/flask](https://github.com/pallets/flask) | `d086db85` | 26 of 26 |
| R | [rstudio/shiny](https://github.com/rstudio/shiny) | `bbc43849` | 25 of 25 |
| Ruby | [sidekiq/sidekiq](https://github.com/sidekiq/sidekiq) | `0aaab7f3` | 26 of 26 |
| Rust | [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep) | `6892bc2b` | 27 of 27 |
| Scala | [apache/datafusion-comet](https://github.com/apache/datafusion-comet) | `c4a0b1f2` | 30 of 30 |
| Solidity | [morpho-org/vault-v2](https://github.com/morpho-org/vault-v2) | `21a03f60` | 29 of 29 |
| Swift | [apple/swift-argument-parser](https://github.com/apple/swift-argument-parser) | `38ca4ece` | 34 of 34 |
| Tcl | [macports/macports-base](https://github.com/macports/macports-base) | `22f546e2` | 24 of 24 |
| TOML | [helix-editor/helix](https://github.com/helix-editor/helix) | `ba40e547` | 26 of 26 |
| TypeScript | [colinhacks/zod](https://github.com/colinhacks/zod) | `afdac65e` | 28 of 28 |
| SystemVerilog | [lowRISC/ibex](https://github.com/lowRISC/ibex) | `a896ef22` | 33 of 33 |
| YAML | [getsentry/self-hosted](https://github.com/getsentry/self-hosted) | `91a1df0b` | 26 of 26 |
| Zig | [zigtools/zls](https://github.com/zigtools/zls) | `432aaf8e` | 25 of 26 |

## 2. Call graph

The question: *which function does each call reach?* The links found by the engine are compared with those computed by
compiler-based indexers (SCIP, plus Roslyn for C#).

| Repository | Language | Commit | Links in the reference | Found | Recall | Wrong |
|---|---|---|---|---|---|---|
| [google/gson](https://github.com/google/gson), module `gson` | Java | `57731049` | 9,952 | 9,952 | 100% | 0 |
| [google/leveldb](https://github.com/google/leveldb), without `third_party` | C++ | `29465588` | 5,825 | 5,825 | 100% | 0 |
| [spf13/cobra](https://github.com/spf13/cobra) | Go | `adbc8813` | 2,205 | 2,205 | 100% | 0 |
| [square/kotlinpoet](https://github.com/square/kotlinpoet), module `kotlinpoet` | Kotlin | `96d4ebed` | 8,870 | 8,828 | 99.5% | 0 |
| [serilog/serilog](https://github.com/serilog/serilog) | C# | `6d9fc0b8` | 3,353 | 3,338 | 99.6% | 0 |

Of the 57 links not found, 52 are reported in the answers as unresolved calls and 5 are missing without notice.

"Wrong" counts the links that contradict the reference. A few links concern calls that the reference does not resolve, and
could not be checked. The reference excludes 33 links whose caller could not be matched (31 in leveldb, 2 in kotlinpoet).

## Limits

- **Your results may be lower.** These repositories were also used to improve the engine, and other code may contain cases
  not met here.
- **The analysis is static.** Calls decided at run time, or on values whose type is not written, may stay unresolved or be
  listed only as possible.
- **Relations over several steps are less complete** than direct ones, for example the callers of the callers.
- **Not everything is measured.** Semantic search is not part of these tests, and the common questions were asked to an
  earlier internal build, not to the published code.
- **Treat the answers as a guide**: before a risky change, check the code too.

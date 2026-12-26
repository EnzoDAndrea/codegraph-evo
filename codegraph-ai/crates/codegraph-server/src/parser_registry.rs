// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Selects parsers by file content (shebang, Verilog and linguist
//   rules), runs parses on a large stack, and publishes header macros and namespaces.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Parser Registry - Manages all language parsers implementing the CodeParser trait.

use codegraph::CodeGraph;
use codegraph_bash::BashParser;
use codegraph_c::CParser;
use codegraph_clojure::ClojureParser;
#[cfg(feature = "extra-languages")]
use codegraph_cobol::CobolParser;
use codegraph_cpp::CppParser;
use codegraph_csharp::CSharpParser;
use codegraph_css::CssParser;
#[cfg(feature = "extra-languages")]
use codegraph_dart::DartParser;
use codegraph_dockerfile::DockerfileParser;
use codegraph_elixir::ElixirParser;
use codegraph_elm::ElmParser;
use codegraph_erlang::ErlangParser;
#[cfg(feature = "extra-languages")]
use codegraph_fortran::FortranParser;
use codegraph_go::GoParser;
use codegraph_groovy::GroovyParser;
use codegraph_haskell::HaskellParser;
use codegraph_hcl::HclParser;
use codegraph_java::JavaParser;
use codegraph_julia::JuliaParser;
use codegraph_kotlin::KotlinParser;
use codegraph_lua::LuaParser;
use codegraph_objc::ObjcParser;
use codegraph_ocaml::OcamlParser;
use codegraph_parser_api::{CodeParser, FileInfo, ParserConfig, ParserError, ParserMetrics};
#[cfg(feature = "extra-languages")]
use codegraph_perl::PerlParser;
use codegraph_php::PhpParser;
use codegraph_python::PythonParser;
#[cfg(feature = "extra-languages")]
use codegraph_r::RParser;
use codegraph_ruby::RubyParser;
use codegraph_rust::RustParser;
use codegraph_scala::ScalaParser;
use codegraph_solidity::SolidityParser;
use codegraph_swift::SwiftParser;
use codegraph_tcl::TclParser;
use codegraph_toml::TomlParser;
use codegraph_typescript::TypeScriptParser;
use codegraph_verilog::VerilogParser;
use codegraph_yaml::YamlParser;
#[cfg(feature = "extra-languages")]
use codegraph_zig::ZigParser;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// GitHub Linguist's `.v` heuristics (`heuristics.yml`) in Linguist's
/// order — Rocq (Coq), Verilog, V; Rocq and V sources are not Verilog. Without a match Linguist uses a
/// statistical classifier; here the first significant element decides: a Verilog source starts with a
/// lowercase keyword, a `` ` `` directive or an attribute, never with an uppercase word, a Rocq attribute
/// `#[` or a `{`, and is not made of `(* … *)` comments only. An empty file stays Verilog.
fn is_verilog_v_source(source: &str) -> bool {
    static PATTERNS: std::sync::OnceLock<(regex::Regex, regex::Regex, regex::Regex)> = std::sync::OnceLock::new();
    let (rocq, verilog, v) = PATTERNS.get_or_init(|| {
        (
            regex::Regex::new(r"(?m)(?:^|\s)(?:Proof|Qed)\.(?:$|\s)|(?:^|\s)Require[ \t]+(Import|Export)\s").unwrap(),
            regex::Regex::new(
                r"(?m)^[ \t]*module\s+[^\s()]+\s*#?\(|^[ \t]*`(?:define|ifdef|ifndef|include|timescale|pragma)|^[ \t]*always[ \t]*@|^[ \t]*initial[ \t]*(begin|@)",
            )
            .unwrap(),
            regex::Regex::new(r"(?m)\$(?:if|else)[ \t]|^[ \t]*fn\s+[^\s()]+\(.*?\).*?\{|^[ \t]*for\s*\{").unwrap(),
        )
    });
    if rocq.is_match(source) {
        return false;
    }
    if verilog.is_match(source) {
        return true;
    }
    if v.is_match(source) {
        return false;
    }
    let (first, paren_comment) = first_significant(source);
    match first {
        Some(rest) => !(rest.starts_with(|c: char| c.is_ascii_uppercase()) || rest.starts_with("#[") || rest.starts_with('{')),
        None => !paren_comment,
    }
}

/// The source after leading whitespace and comments (`(* … *)` nested, `//…`, `/* … */`), and whether a
/// `(* … *)` comment was skipped.
fn first_significant(source: &str) -> (Option<&str>, bool) {
    let mut rest = source;
    let mut paren_comment = false;
    loop {
        rest = rest.trim_start();
        if rest.starts_with("(*") {
            paren_comment = true;
            let (mut depth, mut i, bytes) = (0usize, 0usize, rest.as_bytes());
            while i < bytes.len() {
                if bytes[i..].starts_with(b"(*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*)") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            rest = &rest[i..];
        } else if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |i| &rest[i..]);
        } else if rest.starts_with("/*") {
            rest = rest[2..].find("*/").map_or("", |i| &rest[i + 4..]);
        } else {
            return (if rest.is_empty() { None } else { Some(rest) }, paren_comment);
        }
    }
}

/// the interpreter of a shebang as GitHub Linguist 9.4.0 reads it (`shebang.rb`):
/// the last path component after `#!` (for `env`, the first word after `-…`/`--…` options and `x=y`
/// assignments), without a `.N` version suffix; `sh` that `exec`s `<prog> "$0" "$@"` within the first 5
/// lines is `<prog>`.
fn shebang_interpreter(source: &str) -> Option<String> {
    static PATTERNS: std::sync::OnceLock<[regex::Regex; 5]> = std::sync::OnceLock::new();
    let [path, options, version, exec, osascript] = PATTERNS.get_or_init(|| {
        [
            regex::Regex::new(r"^#!\s*\S+").unwrap(),
            regex::Regex::new(r"^(?:(?:(?:-[i0uCSv]*|--\S+)\s+)+|(?:\S+=\S+\s+)+)").unwrap(),
            regex::Regex::new(r"\.\d+$").unwrap(),
            regex::Regex::new(r#"exec (\w+)[\s"']+\$0[\s"']+\$@"#).unwrap(),
            regex::Regex::new(r"-l\s?").unwrap(),
        ]
    });
    let line = source.split('\n').next()?;
    let found = path.find(line)?;
    let mut rest = &line[found.end()..];
    let mut script = found.as_str().rsplit('/').next()?.to_owned();
    if script == "env" {
        rest = rest.trim_start();
        while let Some(m) = options.find(rest) {
            if m.end() == 0 {
                break;
            }
            rest = &rest[m.end()..];
        }
        script = rest.split_whitespace().next()?.to_owned();
        rest = &rest[script.len()..];
    }
    if let Some(m) = version.find(&script) {
        script.truncate(m.start());
    }
    let script = script.strip_prefix("#!").map_or(script.as_str(), |s| s.trim_start()).to_owned();
    let script = if script == "sh" {
        source.split('\n').take(5).find_map(|l| exec.captures(l).map(|c| c[1].to_owned())).unwrap_or(script)
    } else {
        script
    };
    if script == "osascript" && osascript.is_match(rest) {
        return None;
    }
    Path::new(&script).file_name().map(|n| n.to_string_lossy().into_owned())
}

/// a shebang names an interpreter Linguist assigns only to languages other than Shell.
fn has_non_shell_shebang(source: &str) -> bool {
    shebang_interpreter(source).is_some_and(|i| crate::linguist_interpreters::NON_SHELL_INTERPRETERS.binary_search(&i.as_str()).is_ok())
}

fn is_shell_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["sh", "bash", "zsh"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// the indexed roots, for the resolvers that read files no parser takes (`.proto`).
static WORKSPACE_ROOTS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn workspace_roots() -> Vec<PathBuf> {
    WORKSPACE_ROOTS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Registry of all available language parsers.
pub struct ParserRegistry {
    /// `.gitattributes` `linguist-language` overrides.
    linguist: crate::linguist::LinguistOverrides,
    bash: Arc<BashParser>,
    c: Arc<CParser>,
    clojure: Arc<ClojureParser>,
    #[cfg(feature = "extra-languages")]
    cobol: Arc<CobolParser>,
    cpp: Arc<CppParser>,
    css: Arc<CssParser>,
    csharp: Arc<CSharpParser>,
    #[cfg(feature = "extra-languages")]
    dart: Arc<DartParser>,
    dockerfile: Arc<DockerfileParser>,
    elixir: Arc<ElixirParser>,
    elm: Arc<ElmParser>,
    erlang: Arc<ErlangParser>,
    #[cfg(feature = "extra-languages")]
    fortran: Arc<FortranParser>,
    go: Arc<GoParser>,
    groovy: Arc<GroovyParser>,
    haskell: Arc<HaskellParser>,
    hcl: Arc<HclParser>,
    java: Arc<JavaParser>,
    julia: Arc<JuliaParser>,
    kotlin: Arc<KotlinParser>,
    lua: Arc<LuaParser>,
    objc: Arc<ObjcParser>,
    ocaml: Arc<OcamlParser>,
    #[cfg(feature = "extra-languages")]
    perl: Arc<PerlParser>,
    php: Arc<PhpParser>,
    python: Arc<PythonParser>,
    #[cfg(feature = "extra-languages")]
    r: Arc<RParser>,
    ruby: Arc<RubyParser>,
    rust: Arc<RustParser>,
    scala: Arc<ScalaParser>,
    solidity: Arc<SolidityParser>,
    swift: Arc<SwiftParser>,
    tcl: Arc<TclParser>,
    toml: Arc<TomlParser>,
    typescript: Arc<TypeScriptParser>,
    verilog: Arc<VerilogParser>,
    yaml: Arc<YamlParser>,
    #[cfg(feature = "extra-languages")]
    zig: Arc<ZigParser>,
}

impl ParserRegistry {
    /// Create a new parser registry with default configuration.
    pub fn new() -> Self {
        Self::with_config(ParserConfig::default())
    }

    /// Create a new parser registry with custom configuration.
    pub fn with_config(config: ParserConfig) -> Self {
        Self {
            linguist: Default::default(),
            bash: Arc::new(BashParser::with_config(config.clone())),
            c: Arc::new(CParser::with_config(config.clone())),
            clojure: Arc::new(ClojureParser::with_config(config.clone())),
            #[cfg(feature = "extra-languages")]
            cobol: Arc::new(CobolParser::with_config(config.clone())),
            cpp: Arc::new(CppParser::with_config(config.clone())),
            css: Arc::new(CssParser::with_config(config.clone())),
            csharp: Arc::new(CSharpParser::with_config(config.clone())),
            #[cfg(feature = "extra-languages")]
            dart: Arc::new(DartParser::with_config(config.clone())),
            dockerfile: Arc::new(DockerfileParser::with_config(config.clone())),
            elixir: Arc::new(ElixirParser::with_config(config.clone())),
            elm: Arc::new(ElmParser::with_config(config.clone())),
            erlang: Arc::new(ErlangParser::with_config(config.clone())),
            #[cfg(feature = "extra-languages")]
            fortran: Arc::new(FortranParser::with_config(config.clone())),
            go: Arc::new(GoParser::with_config(config.clone())),
            groovy: Arc::new(GroovyParser::with_config(config.clone())),
            haskell: Arc::new(HaskellParser::with_config(config.clone())),
            hcl: Arc::new(HclParser::with_config(config.clone())),
            java: Arc::new(JavaParser::with_config(config.clone())),
            julia: Arc::new(JuliaParser::with_config(config.clone())),
            kotlin: Arc::new(KotlinParser::with_config(config.clone())),
            lua: Arc::new(LuaParser::with_config(config.clone())),
            objc: Arc::new(ObjcParser::with_config(config.clone())),
            ocaml: Arc::new(OcamlParser::with_config(config.clone())),
            #[cfg(feature = "extra-languages")]
            perl: Arc::new(PerlParser::with_config(config.clone())),
            php: Arc::new(PhpParser::with_config(config.clone())),
            python: Arc::new(PythonParser::with_config(config.clone())),
            #[cfg(feature = "extra-languages")]
            r: Arc::new(RParser::with_config(config.clone())),
            ruby: Arc::new(RubyParser::with_config(config.clone())),
            rust: Arc::new(RustParser::with_config(config.clone())),
            scala: Arc::new(ScalaParser::with_config(config.clone())),
            solidity: Arc::new(SolidityParser::with_config(config.clone())),
            swift: Arc::new(SwiftParser::with_config(config.clone())),
            tcl: Arc::new(TclParser::with_config(config.clone())),
            toml: Arc::new(TomlParser::with_config(config.clone())),
            typescript: Arc::new(TypeScriptParser::with_config(config.clone())),
            verilog: Arc::new(VerilogParser::with_config(config.clone())),
            yaml: Arc::new(YamlParser::with_config(config.clone())),
            #[cfg(feature = "extra-languages")]
            zig: Arc::new(ZigParser::with_config(config)),
        }
    }

    /// Get parser by language identifier.
    pub fn get_parser(&self, language: &str) -> Option<Arc<dyn CodeParser>> {
        match language.to_lowercase().as_str() {
            "bash" | "shell" | "sh" => Some(self.bash.clone()),
            "c" => Some(self.c.clone()),
            "clojure" => Some(self.clojure.clone()),
            #[cfg(feature = "extra-languages")]
            "cobol" => Some(self.cobol.clone()),
            "cpp" | "c++" => Some(self.cpp.clone()),
            "css" => Some(self.css.clone()),
            "csharp" | "c#" => Some(self.csharp.clone()),
            #[cfg(feature = "extra-languages")]
            "dart" => Some(self.dart.clone()),
            "dockerfile" | "containerfile" => Some(self.dockerfile.clone()),
            "elixir" => Some(self.elixir.clone()),
            "elm" => Some(self.elm.clone()),
            "erlang" => Some(self.erlang.clone()),
            #[cfg(feature = "extra-languages")]
            "fortran" => Some(self.fortran.clone()),
            "go" => Some(self.go.clone()),
            "groovy" => Some(self.groovy.clone()),
            "haskell" => Some(self.haskell.clone()),
            "hcl" | "terraform" => Some(self.hcl.clone()),
            "java" => Some(self.java.clone()),
            "julia" => Some(self.julia.clone()),
            "kotlin" => Some(self.kotlin.clone()),
            "lua" => Some(self.lua.clone()),
            "objc" | "objective-c" | "objectivec" => Some(self.objc.clone()),
            "ocaml" => Some(self.ocaml.clone()),
            #[cfg(feature = "extra-languages")]
            "perl" => Some(self.perl.clone()),
            "php" => Some(self.php.clone()),
            "python" => Some(self.python.clone()),
            #[cfg(feature = "extra-languages")]
            "r" => Some(self.r.clone()),
            "ruby" => Some(self.ruby.clone()),
            "rust" => Some(self.rust.clone()),
            "scala" => Some(self.scala.clone()),
            "solidity" | "sol" => Some(self.solidity.clone()),
            "swift" => Some(self.swift.clone()),
            "tcl" => Some(self.tcl.clone()),
            "toml" => Some(self.toml.clone()),
            "typescript" | "javascript" | "typescriptreact" | "javascriptreact" => {
                Some(self.typescript.clone())
            }
            "verilog" | "systemverilog" => Some(self.verilog.clone()),
            "yaml" => Some(self.yaml.clone()),
            #[cfg(feature = "extra-languages")]
            "zig" => Some(self.zig.clone()),
            _ => None,
        }
    }

    /// workspace roots whose `.gitattributes` files
    /// may override the language of the paths below them.
    pub fn set_workspace_roots(&self, roots: &[PathBuf]) {
        *WORKSPACE_ROOTS.lock().unwrap_or_else(|e| e.into_inner()) = roots.to_vec();
        self.linguist.set_roots(roots);
        // the boundary of the `package.json`/`tsconfig.json` facts
        codegraph_typescript::set_workspace_roots(roots);
    }

    /// Whether a `linguist-language` override assigns `path` to a parser.
    pub fn has_linguist_parser(&self, path: &Path) -> bool {
        self.linguist_parser(path).is_some()
    }

    /// Parser declared by a supported `linguist-language` override.
    fn linguist_parser(&self, path: &Path) -> Option<Arc<dyn CodeParser>> {
        self.linguist.language_for(path).and_then(|language| self.get_parser(&language))
    }

    /// Find appropriate parser for a file path.
    ///
    /// Note: C is checked before C++ so `.h` files default to C parsing.
    /// C++-specific extensions (`.hpp`, `.cc`, `.cxx`, `.hh`, `.hxx`) are
    /// only claimed by the C++ parser and resolve correctly.
    pub fn parser_for_path(&self, path: &Path) -> Option<Arc<dyn CodeParser>> {
        if let Some(parser) = self.linguist_parser(path) {
            return Some(parser);
        }
        #[cfg_attr(not(feature = "extra-languages"), allow(unused_mut))]
        let mut parsers: Vec<Arc<dyn CodeParser>> = vec![
            self.bash.clone(),
            self.c.clone(),
            self.clojure.clone(),
            self.cpp.clone(),
            self.css.clone(),
            self.csharp.clone(),
            self.dockerfile.clone(),
            self.elixir.clone(),
            self.elm.clone(),
            self.erlang.clone(),
            self.go.clone(),
            self.groovy.clone(),
            self.haskell.clone(),
            self.hcl.clone(),
            self.java.clone(),
            self.julia.clone(),
            self.kotlin.clone(),
            self.lua.clone(),
            self.objc.clone(),
            self.ocaml.clone(),
            self.php.clone(),
            self.python.clone(),
            self.ruby.clone(),
            self.rust.clone(),
            self.scala.clone(),
            self.solidity.clone(),
            self.swift.clone(),
            self.tcl.clone(),
            self.toml.clone(),
            self.typescript.clone(),
            self.verilog.clone(),
            self.yaml.clone(),
        ];
        // Gated grammars handle distinct extensions (.cob/.dart/.f90/.pl/.r/.zig),
        // so appending them keeps resolution identical.
        #[cfg(feature = "extra-languages")]
        {
            // Explicit element type coerces each Arc<ConcreteParser> to the trait object.
            let extra: [Arc<dyn CodeParser>; 6] = [
                self.cobol.clone(),
                self.dart.clone(),
                self.fortran.clone(),
                self.perl.clone(),
                self.r.clone(),
                self.zig.clone(),
            ];
            parsers.extend(extra);
        }

        parsers.into_iter().find(|p| p.can_parse(path))
    }

    /// Get all supported file extensions.
    pub fn supported_extensions(&self) -> Vec<&str> {
        let mut extensions = Vec::new();
        extensions.extend(self.bash.file_extensions().iter().copied());
        extensions.extend(self.c.file_extensions().iter().copied());
        extensions.extend(self.clojure.file_extensions().iter().copied());
        #[cfg(feature = "extra-languages")]
        extensions.extend(self.cobol.file_extensions().iter().copied());
        extensions.extend(self.cpp.file_extensions().iter().copied());
        extensions.extend(self.css.file_extensions().iter().copied());
        extensions.extend(self.csharp.file_extensions().iter().copied());
        #[cfg(feature = "extra-languages")]
        extensions.extend(self.dart.file_extensions().iter().copied());
        extensions.extend(self.dockerfile.file_extensions().iter().copied());
        extensions.extend(self.elixir.file_extensions().iter().copied());
        extensions.extend(self.elm.file_extensions().iter().copied());
        extensions.extend(self.erlang.file_extensions().iter().copied());
        #[cfg(feature = "extra-languages")]
        extensions.extend(self.fortran.file_extensions().iter().copied());
        extensions.extend(self.go.file_extensions().iter().copied());
        extensions.extend(self.groovy.file_extensions().iter().copied());
        extensions.extend(self.haskell.file_extensions().iter().copied());
        extensions.extend(self.hcl.file_extensions().iter().copied());
        extensions.extend(self.java.file_extensions().iter().copied());
        extensions.extend(self.julia.file_extensions().iter().copied());
        extensions.extend(self.kotlin.file_extensions().iter().copied());
        extensions.extend(self.lua.file_extensions().iter().copied());
        extensions.extend(self.objc.file_extensions().iter().copied());
        extensions.extend(self.ocaml.file_extensions().iter().copied());
        #[cfg(feature = "extra-languages")]
        extensions.extend(self.perl.file_extensions().iter().copied());
        extensions.extend(self.php.file_extensions().iter().copied());
        extensions.extend(self.python.file_extensions().iter().copied());
        #[cfg(feature = "extra-languages")]
        extensions.extend(self.r.file_extensions().iter().copied());
        extensions.extend(self.ruby.file_extensions().iter().copied());
        extensions.extend(self.rust.file_extensions().iter().copied());
        extensions.extend(self.scala.file_extensions().iter().copied());
        extensions.extend(self.solidity.file_extensions().iter().copied());
        extensions.extend(self.swift.file_extensions().iter().copied());
        extensions.extend(self.tcl.file_extensions().iter().copied());
        extensions.extend(self.toml.file_extensions().iter().copied());
        extensions.extend(self.typescript.file_extensions().iter().copied());
        extensions.extend(self.verilog.file_extensions().iter().copied());
        extensions.extend(self.yaml.file_extensions().iter().copied());
        #[cfg(feature = "extra-languages")]
        extensions.extend(self.zig.file_extensions().iter().copied());
        extensions
    }

    /// Get metrics from all parsers.
    pub fn all_metrics(&self) -> Vec<(&str, ParserMetrics)> {
        #[cfg_attr(not(feature = "extra-languages"), allow(unused_mut))]
        let mut metrics: Vec<(&str, ParserMetrics)> = vec![
            ("bash", self.bash.metrics()),
            ("c", self.c.metrics()),
            ("clojure", self.clojure.metrics()),
            ("cpp", self.cpp.metrics()),
            ("css", self.css.metrics()),
            ("csharp", self.csharp.metrics()),
            ("dockerfile", self.dockerfile.metrics()),
            ("elixir", self.elixir.metrics()),
            ("elm", self.elm.metrics()),
            ("erlang", self.erlang.metrics()),
            ("go", self.go.metrics()),
            ("groovy", self.groovy.metrics()),
            ("haskell", self.haskell.metrics()),
            ("hcl", self.hcl.metrics()),
            ("java", self.java.metrics()),
            ("julia", self.julia.metrics()),
            ("kotlin", self.kotlin.metrics()),
            ("lua", self.lua.metrics()),
            ("objc", self.objc.metrics()),
            ("ocaml", self.ocaml.metrics()),
            ("php", self.php.metrics()),
            ("python", self.python.metrics()),
            ("ruby", self.ruby.metrics()),
            ("rust", self.rust.metrics()),
            ("scala", self.scala.metrics()),
            ("solidity", self.solidity.metrics()),
            ("swift", self.swift.metrics()),
            ("tcl", self.tcl.metrics()),
            ("toml", self.toml.metrics()),
            ("typescript", self.typescript.metrics()),
            ("verilog", self.verilog.metrics()),
            ("yaml", self.yaml.metrics()),
        ];
        #[cfg(feature = "extra-languages")]
        metrics.extend([
            ("cobol", self.cobol.metrics()),
            ("dart", self.dart.metrics()),
            ("fortran", self.fortran.metrics()),
            ("perl", self.perl.metrics()),
            ("r", self.r.metrics()),
            ("zig", self.zig.metrics()),
        ]);
        metrics
    }

    /// Check if a file path is supported by any parser.
    pub fn can_parse(&self, path: &Path) -> bool {
        self.parser_for_path(path).is_some()
    }

    /// Parse a file using the appropriate parser.
    pub fn parse_file(&self, path: &Path, graph: &mut CodeGraph) -> Result<FileInfo, ParserError> {
        let parser = self.parser_for_file(path).ok_or_else(|| {
            ParserError::UnsupportedFeature(path.to_path_buf(), "Unsupported file type".to_string())
        })?;

        // a source that is not valid UTF-8 is not a parser error.
        let result = match std::fs::read(path) {
            Ok(bytes) if std::str::from_utf8(&bytes).is_err() => {
                if bytes.len() > parser.config().max_file_size {
                    return Err(ParserError::FileTooLarge(path.to_path_buf(), bytes.len()));
                }
                on_parse_stack(bytes.len(), || parser.parse_source(&source_text(&bytes), path, graph))
            }
            Ok(bytes) => on_parse_stack(bytes.len(), || parser.parse_file(path, graph)),
            Err(_) => on_parse_stack(0, || parser.parse_file(path, graph)),
        };
        if let Ok(info) = &result {
            let source = std::fs::read(path).map(|bytes| source_text(&bytes)).ok();
            if header_macros_wanted(path, parser.language()) {
                if let Some(source) = &source {
                    publish_header_macros(graph, info, source);
                }
            }
            if let Some(source) = &source {
                publish_documentation(graph, info, source, parser.language());
            }
        }
        match result {
            Err(error @ ParserError::SyntaxError(..)) => {
                let source = std::fs::read(path).map(|bytes| source_text(&bytes)).unwrap_or_default();
                syntax_error_file(graph, path, &source, parser.language(), &error)
            }
            other => other,
        }
    }

    /// Parse source code string using the appropriate parser for the given path.
    pub fn parse_source(
        &self,
        source: &str,
        path: &Path,
        graph: &mut CodeGraph,
    ) -> Result<FileInfo, ParserError> {
        let parser = self.parser_for_source(path, source).ok_or_else(|| {
            ParserError::UnsupportedFeature(path.to_path_buf(), "Unsupported file type".to_string())
        })?;

        match on_parse_stack(source.len(), || parser.parse_source(source, path, graph)) {
            Err(error @ ParserError::SyntaxError(..)) => syntax_error_file(graph, path, source, parser.language(), &error),
            Ok(info) => {
                if header_macros_wanted(path, parser.language()) {
                    publish_header_macros(graph, &info, source);
                }
                publish_documentation(graph, &info, source, parser.language());
                Ok(info)
            }
            other => other,
        }
    }

    /// Select the shared .h syntax from original source; other extensions retain
    /// the path-only parser. Comments/linkage alone never reclassify a C header.
    pub fn parser_for_source(&self, path: &Path, source: &str) -> Option<Arc<dyn CodeParser>> {
        if let Some(parser) = self.linguist_parser(path) {
            return Some(parser);
        }
        match path.extension().and_then(|e| e.to_str()) {
            // Linguist's Objective-C heuristic precedes the C++ one
            Some("h") if codegraph_objc::has_objc_syntax(source) => Some(self.objc.clone()),
            Some("h") if codegraph_cpp::has_cpp_syntax(source) => Some(self.cpp.clone()),
            // `.v` is also Rocq (Coq) and V, decided as GitHub Linguist does.
            Some("v") if !is_verilog_v_source(source) => None,
            // Linguist reads the shebang before the extension.
            _ if is_shell_extension(path) && has_non_shell_shebang(source) => None,
            // an extensionless script is the language Linguist assigns to its interpreter.
            None => self.parser_for_path(path).or_else(|| self.shebang_parser(source)),
            _ => self.parser_for_path(path),
        }
    }

    /// the parser of the one supported language Linguist 9.4.0 assigns to the shebang interpreter
    /// (`sh`/`bash` → Shell, `node` → JavaScript, `python3` → Python …); none when the interpreter is unknown or names
    /// several supported languages.
    fn shebang_parser(&self, source: &str) -> Option<Arc<dyn CodeParser>> {
        let interpreter = shebang_interpreter(source)?;
        let table = &crate::linguist_interpreters::INTERPRETER_LANGUAGES;
        let index = table.binary_search_by(|(i, _)| (*i).cmp(interpreter.as_str())).ok()?;
        let mut parsers = table[index].1.iter().filter_map(|language| self.get_parser(language));
        let parser = parsers.next()?;
        parsers.all(|other| other.language() == parser.language()).then_some(parser)
    }

    /// File selector used by parsing and telemetry. Preserve native size/I/O
    /// errors; oversized headers are never read merely to determine language.
    pub fn parser_for_file(&self, path: &Path) -> Option<Arc<dyn CodeParser>> {
        if (matches!(path.extension().and_then(|e| e.to_str()), Some("h" | "v")) || is_shell_extension(path))
            && std::fs::metadata(path).is_ok_and(|m| m.len() <= self.c.config().max_file_size as u64) {
            if let Ok(bytes) = std::fs::read(path) { return self.parser_for_source(path, &source_text(&bytes)); }
        }
        let parser = self.parser_for_path(path);
        if parser.is_none() && path.extension().is_none()
            && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= self.c.config().max_file_size as u64) {
            // only the first KiB of an extensionless file is read; a binary file is never a script
            use std::io::Read;
            let mut head = Vec::with_capacity(1024);
            if std::fs::File::open(path).and_then(|f| f.take(1024).read_to_end(&mut head)).is_ok() && !head.contains(&0) {
                return self.shebang_parser(&String::from_utf8_lossy(&head));
            }
        }
        parser
    }

    /// Get language name for a file path.
    ///
    /// Note: `.h` files return `"c"` by convention (C-compatible headers).
    /// Use `.hpp`/`.hh`/`.hxx` for C++ headers.
    pub fn language_for_path(&self, path: &Path) -> Option<&'static str> {
        // Note: C is checked before C++ so `.h` files default to C parsing.
        if self.c.can_parse(path) {
            if self.cpp.can_parse(path) {
                if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                    if matches!(ext, "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "c++" | "h++" | "tcc" | "tpp" | "txx" | "ipp" | "inl" | "ixx" | "cppm") {
                        return Some("cpp");
                    }
                }
            }
            Some("c")
        } else if self.bash.can_parse(path) {
            Some("bash")
        } else if self.clojure.can_parse(path) {
            Some("clojure")
        } else if self.cpp.can_parse(path) {
            Some("cpp")
        } else if self.csharp.can_parse(path) {
            Some("csharp")
        } else if self.css.can_parse(path) {
            Some("css")
        } else if self.dockerfile.can_parse(path) {
            Some("dockerfile")
        } else if self.elixir.can_parse(path) {
            Some("elixir")
        } else if self.elm.can_parse(path) {
            Some("elm")
        } else if self.erlang.can_parse(path) {
            Some("erlang")
        } else if self.go.can_parse(path) {
            Some("go")
        } else if self.groovy.can_parse(path) {
            Some("groovy")
        } else if self.haskell.can_parse(path) {
            Some("haskell")
        } else if self.hcl.can_parse(path) {
            Some("hcl")
        } else if self.java.can_parse(path) {
            Some("java")
        } else if self.julia.can_parse(path) {
            Some("julia")
        } else if self.kotlin.can_parse(path) {
            Some("kotlin")
        } else if self.lua.can_parse(path) {
            Some("lua")
        } else if self.objc.can_parse(path) {
            Some("objc")
        } else if self.ocaml.can_parse(path) {
            Some("ocaml")
        } else if self.php.can_parse(path) {
            Some("php")
        } else if self.python.can_parse(path) {
            Some("python")
        } else if self.ruby.can_parse(path) {
            Some("ruby")
        } else if self.rust.can_parse(path) {
            Some("rust")
        } else if self.scala.can_parse(path) {
            Some("scala")
        } else if self.solidity.can_parse(path) {
            Some("solidity")
        } else if self.swift.can_parse(path) {
            Some("swift")
        } else if self.tcl.can_parse(path) {
            Some("tcl")
        } else if self.toml.can_parse(path) {
            Some("toml")
        } else if self.typescript.can_parse(path) {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                match ext {
                    "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
                    "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
                    _ => Some("typescript"),
                }
            } else {
                Some("typescript")
            }
        } else if self.verilog.can_parse(path) {
            Some("verilog")
        } else if self.yaml.can_parse(path) {
            Some("yaml")
        } else {
            self.extra_language_for_path(path)
        }
    }

    /// Resolve a path to one of the `extra-languages` grammars (cobol / dart /
    /// fortran / perl / r / zig). `None` when the feature is disabled.
    #[cfg(feature = "extra-languages")]
    fn extra_language_for_path(&self, path: &Path) -> Option<&'static str> {
        if self.cobol.can_parse(path) {
            Some("cobol")
        } else if self.dart.can_parse(path) {
            Some("dart")
        } else if self.fortran.can_parse(path) {
            Some("fortran")
        } else if self.perl.can_parse(path) {
            Some("perl")
        } else if self.r.can_parse(path) {
            Some("r")
        } else if self.zig.can_parse(path) {
            Some("zig")
        } else {
            None
        }
    }

    #[cfg(not(feature = "extra-languages"))]
    fn extra_language_for_path(&self, _path: &Path) -> Option<&'static str> {
        None
    }
}

impl Default for ParserRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// the stack of the parse thread. Parser visitors are recursive and a
/// 1 MiB source can nest hundreds of thousands of levels (a gperf table broken by `#line` is a
/// 13026-level comma chain for tree-sitter-cpp); the memory is reserved, touched only by deep trees.
/// Release frames hold the deepest 1 MiB chain (~500000 levels) in 1 GiB; debug frames are larger.
/// a larger source has as much for each MiB.
const PARSE_STACK_BYTES: usize = if cfg!(debug_assertions) { 4 << 30 } else { 1 << 30 };

/// Run one parse on a dedicated thread with `PARSE_STACK_BYTES` of stack, whatever the caller's
/// thread (tokio workers, the watcher, the helper): same result, no abort by depth.
fn on_parse_stack<T: Send>(bytes: usize, parse: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("codegraph-parse".into())
            .stack_size(PARSE_STACK_BYTES * bytes.div_ceil(1 << 20).max(1))
            .spawn_scoped(scope, parse)
            .expect("spawn the parse thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// a `.h` header read by a
/// parser other than the C++ one (C, Objective-C) still publishes its `#define`s for the C++ units including it.
fn header_macros_wanted(path: &Path, language: &str) -> bool {
    language != "cpp" && path.extension().and_then(|e| e.to_str()) == Some("h")
}

/// the `#define`s of the header, classified as, on its `CodeFile`.
fn publish_header_macros(graph: &mut CodeGraph, info: &FileInfo, source: &str) {
    publish_header_macro_namespaces(graph, info, source);
    let lists = codegraph_cpp::macro_definition_properties(source);
    if lists.is_empty() {
        return;
    }
    let Ok(node) = graph.get_node(info.file_id) else { return };
    let mut properties = node.properties.clone();
    for (key, names) in lists {
        properties = properties.with(key, names);
    }
    let _ = graph.update_node_properties(info.file_id, properties);
}

/// the macro nodes of a header another
/// parser read get the brace effect and identifier value the C++ parser would record, and `cpp_macro_scanned` (the
/// effect is known, also when there is none): a C++ unit including the header can use its namespace macros.
fn publish_header_macro_namespaces(graph: &mut CodeGraph, info: &FileInfo, source: &str) {
    let facts = codegraph_cpp::macro_namespace_facts(source);
    if facts.is_empty() {
        return;
    }
    let Ok(contained) = graph.get_neighbors(info.file_id, codegraph::Direction::Outgoing) else { return };
    let mut updates = Vec::new();
    for id in contained {
        let Ok(node) = graph.get_node(id) else { continue };
        let p = &node.properties;
        if node.node_type != codegraph::NodeType::Generic || p.get_bool("is_macro") != Some(true) {
            continue;
        }
        let (Some(name), Some(line)) = (p.get_string("name"), p.get_int("line_start")) else { continue };
        let Some((_, _, effect, identifier, body, conditions)) =
            facts.iter().find(|(fact, start, ..)| fact == name && *start as i64 == line)
        else {
            continue;
        };
        let mut properties = codegraph::PropertyMap::new().with("cpp_macro_scanned", true);
        if let Some(effect) = effect {
            properties = properties.with("cpp_brace_effect", effect.clone());
        }
        if let Some(identifier) = identifier {
            properties = properties.with("cpp_macro_identifier", identifier.clone());
        }
        if let Some(body) = body {
            properties = properties.with("cpp_macro_body", body.clone());
        }
        if !conditions.is_empty() {
            properties = properties.with("cpp_conditions", conditions.clone());
        }
        updates.push((id, properties));
    }
    for (id, properties) in updates {
        let _ = graph.update_node_properties(id, properties);
    }
}

/// a source its parser rejects for syntax is one CodeFile
/// `parse_status: syntax_error` without symbols (explicit loss of recall, never wrong data):
/// nodes the failed parse may have added are removed first.
fn syntax_error_file(
    graph: &mut CodeGraph,
    path: &Path,
    source: &str,
    language: &str,
    error: &ParserError,
) -> Result<FileInfo, ParserError> {
    for id in crate::watcher::FileWatcher::owned_node_ids(graph, path) {
        let _ = graph.delete_node(id);
    }
    let message = match error {
        ParserError::SyntaxError(_, line, column, message) => format!("{line}:{column}: {message}"),
        other => other.to_string(),
    };
    let line_count = source.lines().count();
    let props = codegraph::PropertyMap::new()
        .with("name", path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string())
        .with("path", path.display().to_string())
        .with("language", language)
        .with("line_count", line_count as i64)
        .with("parse_status", "syntax_error")
        .with("parse_error", message.chars().take(200).collect::<String>());
    let file_id = graph
        .add_node(codegraph::NodeType::CodeFile, props)
        .map_err(|e| ParserError::GraphError(e.to_string()))?;
    Ok(FileInfo {
        file_path: path.to_path_buf(),
        file_id,
        functions: Vec::new(),
        classes: Vec::new(),
        traits: Vec::new(),
        imports: Vec::new(),
        parse_time: std::time::Duration::ZERO,
        line_count,
        byte_count: source.len(),
    })
}

/// the file's text, with every byte of each invalid UTF-8 sequence
/// (maximal subpart, as `str::from_utf8` reports it) replaced by U+001A SUBSTITUTE, so
/// lines, columns and byte offsets stay those of the file.
pub fn source_text(mut bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    loop {
        match std::str::from_utf8(bytes) {
            Ok(valid) => {
                text.push_str(valid);
                return text;
            }
            Err(error) => {
                let (valid, rest) = bytes.split_at(error.valid_up_to());
                text.push_str(std::str::from_utf8(valid).unwrap());
                let invalid = error.error_len().unwrap_or(rest.len());
                text.extend(std::iter::repeat_n('\u{1a}', invalid));
                bytes = &rest[invalid..];
            }
        }
    }
}


/// the comment syntax of a language, for the documentation a parser did not extract.
fn comment_syntax(language: &str) -> codegraph_parser_api::CommentSyntax<'static> {
    use codegraph_parser_api::CommentSyntax;
    const C_LIKE: CommentSyntax = CommentSyntax { line: &["///", "//!", "//"], block: &[("/*", "*/")] };
    const HASH: CommentSyntax = CommentSyntax { line: &["#"], block: &[] };
    const DASH: CommentSyntax = CommentSyntax { line: &["--"], block: &[("{-", "-}"), ("--[[", "]]")] };
    match language {
        "python" | "ruby" | "perl" | "r" | "bash" | "shell" | "tcl" | "julia" | "elixir" | "yaml" | "toml" | "dockerfile"
        | "hcl" => HASH,
        "lua" | "haskell" | "elm" => DASH,
        "ocaml" => CommentSyntax { line: &[], block: &[("(*", "*)")] },
        "erlang" => CommentSyntax { line: &["%"], block: &[] },
        "clojure" => CommentSyntax { line: &[";"], block: &[] },
        "fortran" => CommentSyntax { line: &["!"], block: &[] },
        "cobol" => CommentSyntax { line: &["*>", "*"], block: &[] },
        _ => C_LIKE,
    }
}

/// every symbol of the file without `doc`
/// gets the comment right above its declaration (above its decorators, attributes or type signature), whatever the
/// language; a `doc` set by the parser is kept.
fn publish_documentation(graph: &mut CodeGraph, info: &codegraph_parser_api::FileInfo, source: &str, language: &str) {
    use codegraph::{Direction, EdgeType, NodeType};
    let syntax = comment_syntax(language);
    let lines: Vec<&str> = source.lines().collect();
    // the symbols of the file: everything reachable from the file node through `Contains`
    let mut stack = vec![info.file_id];
    stack.extend(info.functions.iter().chain(&info.classes).chain(&info.traits).copied());
    let mut seen = std::collections::HashSet::new();
    let mut updates = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        for child in graph.get_neighbors(id, Direction::Outgoing).unwrap_or_default() {
            let contains = graph.get_edges_between(id, child).unwrap_or_default().iter()
                .any(|e| graph.get_edge(*e).is_ok_and(|e| e.edge_type == EdgeType::Contains));
            if contains {
                stack.push(child);
            }
        }
        let Ok(node) = graph.get_node(id) else { continue };
        if !matches!(node.node_type, NodeType::Function | NodeType::Class | NodeType::Interface | NodeType::Type)
            || node.properties.get_string("doc").is_some_and(|d| !d.trim().is_empty())
        {
            continue;
        }
        let Some(mut line) = node.properties.get_int("line_start").map(|l| l as usize) else { continue };
        let simple = node.properties.get_string("name").unwrap_or("").rsplit(['.', ':', '$']).next().unwrap_or("").to_owned();
        // decorators, attributes and type signatures between the comment and the declaration
        while line >= 2 {
            let above = lines.get(line - 2).map(|l| l.trim_start()).unwrap_or("");
            let signature = !simple.is_empty()
                && above.strip_prefix(simple.as_str()).is_some_and(|rest| rest.trim_start().starts_with(':'));
            if above.starts_with('@') || above.starts_with("#[") || (above.starts_with('[') && above.ends_with(']')) || signature {
                line -= 1;
            } else {
                break;
            }
        }
        if let Some(doc) = codegraph_parser_api::leading_comment(source, line, &syntax).filter(|d| !d.trim().is_empty()) {
            updates.push((id, doc));
        }
    }
    for (id, doc) in updates {
        let _ = graph.update_node_properties(id, codegraph::PropertyMap::new().with("doc", doc));
    }
}

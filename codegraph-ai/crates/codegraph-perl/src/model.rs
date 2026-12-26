// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the packages, subs and sub
//! sites of one Perl file.
//!
//! `package P;` holds until the next `package` of the same block, `package P { … }` inside
//! its block. Sites carry the line of the statement that contains them (the compiler's
//! COP line; Perl ops have no column) besides their own position.

use serde::Serialize;
use tree_sitter::Node;

/// Perl core keywords (`CORE/keywords.h` of Perl 5.40): built-in operators, not subs.
/// (`dump` is not one since perl 5.30: `dump()` calls a sub, the op is `CORE::dump`)
const KEYWORDS: &[&str] = &[
    "__FILE__", "__LINE__", "__PACKAGE__", "__CLASS__", "__DATA__", "__END__", "__SUB__", "ADJUST", "AUTOLOAD", "BEGIN",
    "UNITCHECK", "DESTROY", "END", "INIT", "CHECK", "abs", "accept", "alarm", "and", "atan2", "bind", "binmode", "bless",
    "break", "caller", "catch", "chdir", "chmod", "chomp", "chop", "chown", "chr", "chroot", "class", "close", "closedir",
    "cmp", "connect", "continue", "cos", "crypt", "dbmclose", "dbmopen", "default", "defer", "defined", "delete", "die",
    "do", "each", "else", "elsif", "endgrent", "endhostent", "endnetent", "endprotoent", "endpwent",
    "endservent", "eof", "eq", "eval", "evalbytes", "exec", "exists", "exit", "exp", "fc", "fcntl", "field", "fileno",
    "finally", "flock", "for", "foreach", "fork", "format", "formline", "ge", "getc", "getgrent", "getgrgid", "getgrnam",
    "gethostbyaddr", "gethostbyname", "gethostent", "getlogin", "getnetbyaddr", "getnetbyname", "getnetent",
    "getpeername", "getpgrp", "getppid", "getpriority", "getprotobyname", "getprotobynumber", "getprotoent",
    "getpwent", "getpwnam", "getpwuid", "getservbyname", "getservbyport", "getservent", "getsockname", "getsockopt",
    "given", "glob", "gmtime", "goto", "grep", "gt", "hex", "if", "index", "int", "ioctl", "isa", "join", "keys", "kill",
    "last", "lc", "lcfirst", "le", "length", "link", "listen", "local", "localtime", "lock", "log", "lstat", "lt", "m",
    "map", "method", "mkdir", "msgctl", "msgget", "msgrcv", "msgsnd", "my", "ne", "next", "no", "not", "oct", "open",
    "opendir", "or", "ord", "our", "pack", "package", "pipe", "pop", "pos", "print", "printf", "prototype", "push", "q",
    "qq", "qr", "quotemeta", "qw", "qx", "rand", "read", "readdir", "readline", "readlink", "readpipe", "recv", "redo",
    "ref", "rename", "require", "reset", "return", "reverse", "rewinddir", "rindex", "rmdir", "s", "say", "scalar",
    "seek", "seekdir", "select", "semctl", "semget", "semop", "send", "setgrent", "sethostent", "setnetent", "setpgrp",
    "setpriority", "setprotoent", "setpwent", "setservent", "setsockopt", "shift", "shmctl", "shmget", "shmread",
    "shmwrite", "shutdown", "sin", "sleep", "socket", "socketpair", "sort", "splice", "split", "sprintf", "sqrt",
    "srand", "stat", "state", "study", "sub", "substr", "symlink", "syscall", "sysopen", "sysread", "sysseek", "system",
    "syswrite", "tell", "telldir", "tie", "tied", "time", "times", "tr", "try", "truncate", "uc", "ucfirst", "umask",
    "undef", "unless", "unlink", "unpack", "unshift", "untie", "until", "use", "utime", "values", "vec", "wait",
    "waitpid", "wantarray", "warn", "when", "while", "write", "x", "xor", "y",
];

/// keywords of features (`class`, `try`, `defer`, `switch`): ordinary subs where the grammar read a call.
const FEATURE_KEYWORDS: &[&str] = &["field", "class", "method", "ADJUST", "try", "catch", "finally", "defer", "given", "when", "default", "break"];

#[derive(Debug, Clone, Serialize)]
pub struct Package {
    pub name: String,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sub {
    pub name: String,
    pub package: String,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
    /// sub attributes (`:lvalue`, `:Local`, `:Args(1)`): (name, value).
    #[serde(skip)]
    pub attributes: Vec<(String, Option<String>)>,
    /// every value returned is blessed into the class the sub is called on (`bless`), or comes from
    /// the constructor of its parent (`super`)
    pub constructs: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    /// The sub or method name (without package).
    pub name: String,
    /// `P` of `P::f` (calls), the static class of a method (`Bareword->m`), else None.
    pub package: Option<String>,
    /// call | ref | goto | sort | method
    pub kind: &'static str,
    /// Methods: the invocant is a class name (static) or not (dynamic, `SUPER::`).
    pub dynamic: bool,
    /// The package of the statement (an unqualified name is looked up there).
    pub current: String,
    pub line: usize,
    pub col: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub statement_line: usize,
    /// last line of that statement (the compiler's COP line is one of its lines).
    pub statement_end_line: usize,
    pub caller: Option<usize>,
    /// `$x->m` with `$x` the sub's invocant (`my $x = shift;` / `my ($x, …) = @_;` as the
    /// first statement, never re-bound in the sub)
    pub self_invocant: bool,
    /// the invocant is an object built by this constructor (class, sub): `C->new->m`, or `$x->m`
    /// with `my $x = C->new(…)` the only binding of `$x` in its sub (or in the whole file for a file variable)
    pub constructed: Option<(String, String)>,
    /// `$self->{key}->m`: the key
    pub self_field: Option<String>,
}

/// a name a package gets at run time: `has NAME` (accessor) or `use constant NAME` (constant).
#[derive(Debug, Clone, Serialize)]
pub struct Generated {
    pub name: String,
    pub package: String,
    /// accessor | constant
    pub kind: &'static str,
    pub line_start: usize,
    pub line_end: usize,
    pub signature: String,
}

/// `use M LIST` / `require M` (a module name), in the package of the statement.
#[derive(Debug, Clone, Serialize)]
pub struct Import {
    pub module: String,
    pub package: String,
    pub line: usize,
    /// use | require
    pub kind: &'static str,
    /// The names of the explicit import list (`qw(f g)`, `'f'`), without tags, options and variables.
    pub symbols: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub packages: Vec<Package>,
    pub subs: Vec<Sub>,
    #[serde(skip)]
    pub generated: Vec<Generated>,
    #[serde(skip)]
    pub imports: Vec<Import>,
    /// (package, parent) of `use parent/base`, `use Mojo::Base`, `@ISA = (…)`, in source order.
    #[serde(skip)]
    pub parents: Vec<(String, String)>,
    #[serde(skip)]
    pub sites: Vec<Site>,
    /// `package::name` of every typeglob the file assigns statically (`*Test::Builder::new = \&new_new`,
    /// `local *f = sub { … }`): a sub of that name may be replaced at run time.
    #[serde(skip)]
    pub rebound: Vec<String>,
    /// (package, key, value) of every `$x->{key} = …` and of the pairs of the hashes blessed; the
    /// value is a construction, or `None`; the key `*` is one the source does not write
    #[serde(skip)]
    pub fields: Vec<(String, String, Option<(String, String)>)>,
}

fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

/// variable -> the constructor call of its single binding (`None`: bound otherwise or twice).
type Bindings = std::collections::HashMap<String, Option<(String, String)>>;

fn node_text(node: Node, source: &[u8]) -> String {
    String::from_utf8_lossy(&source[node.byte_range()]).trim().to_owned()
}

/// `C->sub(…)` with `C` a class name.
fn construction(node: Node, source: &[u8]) -> Option<(String, String)> {
    // `new C(…)`
    if node.kind() == "ambiguous_function_call_expression" && field(node, "function").is_some_and(|f| node_text(f, source) == "new") {
        let mut class = field(node, "arguments")?;
        if class.kind() == "function_call_expression" {
            class = field(class, "function")?;
        }
        let class = matches!(class.kind(), "function" | "bareword").then(|| node_text(class, source))?;
        return class.starts_with(|c: char| c.is_ascii_uppercase()).then(|| (class, "new".to_owned()));
    }
    let class = field(node, "invocant").filter(|i| node.kind() == "method_call_expression" && i.kind() == "bareword")?;
    let sub = node_text(field(node, "method")?, source);
    (!sub.contains(':') && !sub.starts_with(['$', '&'])).then(|| (node_text(class, source), sub))
}

/// `$x->{key}`: `{}$x` and the key.
fn held(node: Node, source: &[u8]) -> Option<(String, String)> {
    let of = named(node).into_iter().next().filter(|s| node.kind() == "hash_element_expression" && s.kind() == "scalar")?;
    let key = field(node, "key").filter(|k| k.kind() == "autoquoted_bareword")?;
    Some((format!("{{}}{}", node_text(of, source)), node_text(key, source)))
}

/// `bless OBJECT, CLASS`: the object and the class as written, `None` for the package of the call.
fn blessing<'t>(node: Node<'t>, source: &[u8]) -> Option<(Node<'t>, Option<String>)> {
    let called = matches!(node.kind(), "function_call_expression" | "ambiguous_function_call_expression") && field(node, "function").is_some_and(|f| node_text(f, source) == "bless");
    let given = field(node, "arguments").filter(|_| called)?;
    let arguments = if given.kind() == "list_expression" { named(given) } else { vec![given] };
    let object = arguments.first()?;
    Some((*object, arguments.get(1).map(|c| node_text(*c, source).split_whitespace().collect())))
}

/// the class of the object in `variable` is set again, to one that may not be its own.
fn blessed_again(body: Node, source: &[u8], variable: &str) -> bool {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if let Some((object, class)) = blessing(n, source) {
            let own = class.is_none_or(|c| c == "__PACKAGE__" || c.trim_start_matches("ref").trim_matches(['(', ')']) == variable);
            if node_text(object, source) == variable && !own {
                return true;
            }
        }
        stack.extend(named(n));
    }
    false
}

fn bindings(body: Node, source: &[u8]) -> Bindings {
    let mut out = Bindings::new();
    let mut declared = std::collections::HashSet::new();
    let mut bind = |name: String, value: Option<(String, String)>| {
        out.entry(name).and_modify(|v| *v = None).or_insert(value);
    };
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        // `bless $o, 'D'` gives the object in $o another class
        if let Some((object, _)) = blessing(n, source).filter(|(o, _)| o.kind() == "scalar") {
            bind(node_text(object, source), None);
        }
        match n.kind() {
            "assignment_expression" => {
                if let Some(left) = field(n, "left") {
                    let target = if left.kind() == "variable_declaration" { field(left, "variable") } else { Some(left) };
                    match target.filter(|t| t.kind() == "scalar") {
                        Some(t) => {
                            let plain = field(n, "operator").is_none_or(|o| node_text(o, source) == "=");
                            bind(node_text(t, source), field(n, "right").filter(|_| plain).and_then(|r| construction(r, source).or_else(|| held(r, source))));
                        }
                        None if left.kind() == "variable_declaration" || left.kind() == "parenthesized_expression" => {
                            let mut names = vec![left];
                            while let Some(x) = names.pop() {
                                if x.kind() == "scalar" { bind(node_text(x, source), None) } else { names.extend(named(x)) }
                            }
                        }
                        None => {}
                    }
                }
            }
            "for_statement" | "foreach_statement" => {
                if let Some(v) = field(n, "variable") {
                    bind(node_text(v, source).trim_start_matches("my ").trim().to_owned(), None);
                }
            }
            // a reference to the variable may assign it
            "refgen_expression" => named(n).into_iter().filter(|c| c.kind() == "scalar").for_each(|c| bind(node_text(c, source), None)),
            "variable_declaration" => {
                // the same name declared in two scopes is two variables
                for v in named(n).into_iter().filter(|v| v.kind() == "scalar") {
                    let name = node_text(v, source);
                    if !declared.insert(name.clone()) {
                        bind(name, None);
                    }
                }
            }
            _ => {}
        }
        stack.extend(named(n));
    }
    out
}

/// What the values a sub returns are: objects of the class it is called on, whose name is in the variable `class`.
fn constructs<'t>(body: Node<'t>, source: &[u8], class: &str) -> Option<&'static str> {
    let bless = |n: Node<'t>| -> Option<Node<'t>> {
        let called = matches!(n.kind(), "function_call_expression" | "ambiguous_function_call_expression") && field(n, "function").is_some_and(|f| node_text(f, source) == "bless");
        let arguments = named(field(n, "arguments").filter(|a| called && a.kind() == "list_expression")?);
        let [object, into] = arguments[..] else { return None };
        let into: String = node_text(into, source).split_whitespace().collect();
        (into == class || into == format!("ref({class})||{class}") || into == format!("ref{class}||{class}")).then_some(object)
    };
    // the variables blessed into another class
    let mut other: Vec<String> = Vec::new();
    // the variables blessed in place or assigned a blessed value
    let mut blessed: Vec<(String, &'static str)> = Vec::new();
    let mut returned = Vec::new();
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if let Some(object) = bless(n) {
            blessed.push((node_text(object, source), "bless"));
        } else if let Some((object, _)) = blessing(n, source) {
            other.push(node_text(object, source));
        }
        if n.kind() == "assignment_expression" {
            if let (Some(left), Some(right)) = (field(n, "left"), field(n, "right")) {
                let target = if left.kind() == "variable_declaration" { field(left, "variable") } else { Some(left) };
                let parent = right.kind() == "method_call_expression" && field(right, "invocant").is_some_and(|i| node_text(i, source) == class)
                    && field(right, "method").is_some_and(|m| node_text(m, source).starts_with("SUPER::"));
                if let Some(t) = target.filter(|t| t.kind() == "scalar" && (parent || bless(right).is_some())) {
                    blessed.push((node_text(t, source), if parent { "super" } else { "bless" }));
                }
            }
        }
        if n.kind() == "return_expression" {
            returned.push(named(n).into_iter().next()?);
        }
        if n.kind() != "anonymous_subroutine_expression" {
            stack.extend(named(n));
        }
    }
    let last = named(body).into_iter().rfind(|s| s.kind() != "comment").and_then(|s| if s.kind() == "expression_statement" { named(s).into_iter().next() } else { Some(s) })?;
    if last.kind() != "return_expression" {
        returned.push(last);
    }
    let mut kinds = returned.into_iter().map(|r| {
        if bless(r).is_some() {
            return Some("bless");
        }
        let name = node_text(r, source);
        if other.contains(&name) {
            return None;
        }
        blessed.iter().filter(|(n, _)| r.kind() == "scalar" && *n == name).map(|(_, k)| *k).min()
    });
    let first = kinds.next()??;
    kinds.all(|k| k == Some(first)).then_some(first)
}

fn line(node: Node) -> usize {
    node.start_position().row + 1
}

fn end_line(node: Node) -> usize {
    let end = node.end_position();
    if end.column == 0 && end.row > node.start_position().row { end.row } else { end.row + 1 }
}

/// perl's name of a package: `main::Foo` and `::Foo` are `Foo` (and `main::` / `::` alone `main`); the old
/// separator `'` is `::` (`main'a`).
fn normalize_package(name: &str) -> String {
    let name = name.replace('\'', "::");
    let mut rest = name.as_str();
    loop {
        if let Some(r) = rest.strip_prefix("::") {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("main::") {
            rest = r;
        } else {
            break;
        }
    }
    let rest = rest.trim_end_matches("::");
    if rest.is_empty() { "main".to_owned() } else { rest.to_owned() }
}

/// a possibly qualified name (`P::f`, `::f`, `main::P::f`, `P'f`): (normalized package, base name).
fn split_qualified(text: &str) -> (Option<String>, String) {
    let text = text.replace('\'', "::");
    match text.rsplit_once("::") {
        Some((p, n)) => (Some(normalize_package(p)), n.to_owned()),
        None => (None, text),
    }
}

struct Builder<'s> {
    source: &'s [u8],
    model: Model,
    package: String,
    caller: Option<usize>,
    statement_line: usize,
    statement_end_line: usize,
    /// `use feature 'keyword_any'`/`'keyword_all'` in the file makes `any {…}`/`all {…}` operators.
    keyword_any_all: bool,
    /// names of the lexical subs (`my sub f`, `state sub f`) visible in each enclosing block.
    lexical_subs: Vec<Vec<String>>,
    /// `our sub f` declarations (name, package) of each enclosing block.
    our_subs: Vec<Vec<(String, String)>>,
    /// (package, name) of the subs this file declares.
    package_subs: std::collections::HashSet<(String, String)>,
    /// names of the subs this file declares (`sub NAME`), for the indirect object syntax.
    file_subs: std::collections::HashSet<String>,
    /// what decides whether a bareword term calls a sub.
    barewords: BarewordContext,
    /// the invocant variable of the sub whose body is walked
    invocant: Option<String>,
    /// the variables bound in the sub, and in the whole file, with their single construction
    built: Bindings,
    file_built: Bindings,
    /// the sub whose body is walked blesses something
    blesses: bool,
}

/// a value perl folds at compile time (integers apart, as perl's IV/UV).
enum ConstValue {
    Int(i128),
    Num(f64),
    Str(String),
}

fn const_num(v: &ConstValue) -> Option<f64> {
    match v {
        ConstValue::Int(n) => Some(*n as f64),
        ConstValue::Num(n) => Some(*n),
        ConstValue::Str(s) => s.trim().parse::<f64>().ok(),
    }
}

/// a double-quoted string's simple escapes (`\t`, `\n`, `\011`, `\x41`, `\x{263A}`…); None for others.
fn unescape(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            't' => out.push('\t'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            'f' => out.push('\u{c}'),
            'a' => out.push('\u{7}'),
            'e' => out.push('\u{1b}'),
            d @ '0'..='7' => {
                let mut octal = d.to_string();
                while octal.len() < 3 && chars.peek().is_some_and(|c| ('0'..='7').contains(c)) {
                    octal.push(chars.next().unwrap());
                }
                out.push(char::from_u32(u32::from_str_radix(&octal, 8).ok()?)?);
            }
            'x' => {
                let hex: String = if chars.peek() == Some(&'{') {
                    chars.next();
                    let h: String = chars.by_ref().take_while(|c| *c != '}').collect();
                    h
                } else {
                    let mut h = String::new();
                    while h.len() < 2 && chars.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                        h.push(chars.next().unwrap());
                    }
                    h
                };
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            c @ ('\\' | '"' | '\'' | '/' | '-' | '.' | ' ') => out.push(c),
            _ => return None,
        }
    }
    Some(out)
}

/// namespaces whose functions perl itself defines (universal.c, builtin.c…): `Internals::SvREADONLY` is a sub
/// (PerlIO:: and version:: also hold classes, `find PerlIO::Layer 'perlio'`).
const CORE_FUNCTION_PACKAGES: &[&str] = &["Internals", "utf8", "re", "builtin", "mro", "UNIVERSAL"];

/// the symbols of an import list element: every word of a `qw` list, a quoted string only when it is one
/// symbol (`'time'`, `':all'`, `'&f'`) — not a message (`skip_all => 'your system already has no fork'`).
fn import_symbols(kind: &str, text: &str) -> Vec<String> {
    let words = |t: &str| t.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':' || c == '&')).filter(|w| !w.is_empty() && *w != "qw").map(str::to_owned).collect::<Vec<_>>();
    match kind {
        "quoted_word_list" => words(text),
        "string_literal" | "interpolated_string_literal" => {
            let inner = text.get(1..text.len().saturating_sub(1)).unwrap_or("").trim();
            let symbol = !inner.is_empty() && inner.trim_start_matches(['&', ':', '-', '$', '@', '%', '*']).chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
            if symbol { words(inner) } else { Vec::new() }
        }
        _ => words(text),
    }
}

/// default exports (@EXPORT) of common modules: names perl knows as subs after `use Module;`.
const DEFAULT_EXPORTS: &[(&str, &[&str])] = &[
    ("Test::More", &["ok", "use_ok", "require_ok", "is", "isnt", "like", "unlike", "is_deeply", "cmp_ok", "skip", "todo",
        "todo_skip", "pass", "fail", "eq_array", "eq_hash", "eq_set", "plan", "done_testing", "can_ok", "isa_ok", "new_ok",
        "diag", "note", "explain", "subtest", "BAIL_OUT"]),
    ("Test::Simple", &["ok"]),
    ("Carp", &["confess", "croak", "carp"]),
    ("Data::Dumper", &["Dumper"]),
    ("Symbol", &["gensym", "ungensym", "qualify", "qualify_to_ref"]),
    ("Encode", &["decode", "decode_utf8", "encode", "encode_utf8", "str2bytes", "bytes2str", "encodings", "find_encoding",
        "find_mime_encoding", "clone_encoding"]),
    ("File::Basename", &["fileparse", "fileparse_set_fstype", "basename", "dirname"]),
    ("File::Copy", &["copy", "move"]),
    ("File::Path", &["mkpath", "rmtree"]),
    ("Cwd", &["cwd", "getcwd", "fastcwd", "fastgetcwd"]),
    ("Text::Wrap", &["wrap", "fill"]),
    ("Getopt::Long", &["GetOptions"]),
    ("Sys::Hostname", &["hostname"]),
    ("Test2::Tools::Tiny", &["ok", "is", "isnt", "like", "unlike", "is_deeply", "diag", "note", "skip_all", "todo", "plan",
        "done_testing", "warnings", "exception", "tests", "capture"]),
    ("Test2::V0", &["ok", "pass", "fail", "diag", "note", "todo", "skip", "plan", "skip_all", "done_testing", "bail_out", "intercept",
        "context", "gen_event", "def", "do_def", "cmp_ok", "warns", "warning", "warnings", "no_warnings", "subtest", "can_ok", "isa_ok",
        "DOES_ok", "set_encoding", "imported_ok", "not_imported_ok", "ref_ok", "ref_is", "ref_is_not", "mock", "mocked", "dies", "lives",
        "try_ok", "is", "like", "isnt", "unlike", "match", "mismatch", "validator", "hash", "array", "bag", "object", "meta",
        "meta_check", "number", "float", "rounded", "within", "string", "subset", "bool", "check_isa", "number_lt", "number_le",
        "number_ge", "number_gt", "in_set", "not_in_set", "check_set", "item", "field", "call", "call_list", "call_hash", "prop",
        "check", "all_items", "all_keys", "all_vals", "all_values", "etc", "end", "filter_items", "T", "F", "D", "DF", "E", "DNE",
        "FDNE", "U", "L", "event", "fail_events", "exact_ref", "is_refcount", "is_oneref", "refcount"]),
];

/// core modules whose default import (`use File::stat;`) replaces builtins (their @EXPORT, perl 5.43).
const DEFAULT_OVERRIDES: &[(&str, &[&str])] = &[
    ("File::stat", &["stat", "lstat"]),
    ("Time::Piece", &["localtime", "gmtime"]),
    ("Time::localtime", &["localtime"]),
    ("Time::gmtime", &["gmtime"]),
    ("User::pwent", &["getpwent", "getpwuid", "getpwnam"]),
    ("User::grent", &["getgrent", "getgrgid", "getgrnam"]),
    ("Net::hostent", &["gethostbyname", "gethostbyaddr"]),
    ("Net::netent", &["getnetbyname", "getnetbyaddr"]),
    ("Net::protoent", &["getprotobyname", "getprotobynumber", "getprotoent"]),
    ("Net::servent", &["getservbyname", "getservbyport", "getservent"]),
];

/// autodie's tags (Fatal.pm %TAGS, autodie 2.37): `use autodie` is `:default`, `:all` adds `:system`.
const AUTODIE_TAGS: &[(&str, &[&str])] = &[
    (":io", &[":dbm", ":file", ":filesys", ":ipc", ":socket", "read", "seek", "sysread", "syswrite", "sysseek"]),
    (":dbm", &["dbmopen", "dbmclose"]),
    (":file", &["open", "close", "flock", "sysopen", "fcntl", "binmode", "ioctl", "truncate"]),
    (":filesys", &["opendir", "closedir", "chdir", "link", "unlink", "rename", "mkdir", "symlink", "rmdir", "readlink", "chmod", "chown", "utime"]),
    (":ipc", &[":msg", ":semaphore", ":shm", "pipe", "kill"]),
    (":msg", &["msgctl", "msgget", "msgrcv", "msgsnd"]),
    (":threads", &["fork"]),
    (":semaphore", &["semctl", "semget", "semop"]),
    (":shm", &["shmctl", "shmget", "shmread"]),
    (":system", &["system", "exec"]),
    (":socket", &["accept", "bind", "connect", "getsockopt", "listen", "recv", "send", "setsockopt", "shutdown", "socketpair"]),
    (":default", &[":io", ":threads"]),
    (":v207", &[":threads", ":dbm", ":socket", "read", "seek", "sysread", "syswrite", "sysseek", "open", "close", "flock", "sysopen",
        "fcntl", "fileno", "binmode", "ioctl", "truncate", "opendir", "closedir", "chdir", "link", "unlink", "rename", "mkdir",
        "symlink", "rmdir", "readlink", "umask", ":msg", ":semaphore", ":shm", "pipe"]),
    (":v213", &[":v207", "chmod"]),
    (":v214", &[":v213", "chown", "utime", "kill"]),
    (":v225", &[":io", ":threads", "umask", "fileno"]),
    (":all", &[":default", ":system"]),
];

/// the builtins an autodie/Fatal import list replaces (`use autodie;` alone: `:default`; version tags `:2.13`
/// and the like are read as `:default`).
fn autodie_names(words: &[String], autodie: bool) -> std::collections::HashSet<String> {
    let mut todo: Vec<String> = words.iter().filter(|w| *w != ":void" && *w != ":lexical").cloned().collect();
    if todo.is_empty() && autodie {
        todo.push(":default".to_owned());
    }
    let mut out = std::collections::HashSet::new();
    while let Some(w) = todo.pop() {
        if let Some(t) = w.strip_prefix(':') {
            // (a version tag names the list of that autodie release, Fatal.pm `:v207` … `:v225`)
            let tag = if t.starts_with(|c: char| c.is_ascii_digit()) || (t.starts_with('v') && t[1..].starts_with(|c: char| c.is_ascii_digit())) {
                let digits = t.trim_start_matches('v');
                let version: f64 = if digits.contains('.') { digits.parse().unwrap_or(99.0) } else { digits.parse::<f64>().map(|v| v / 100.0).unwrap_or(99.0) };
                match version {
                    v if v < 2.13 => ":v207",
                    v if v < 2.14 => ":v213",
                    v if v < 2.25 => ":v214",
                    v if v < 2.26 => ":v225",
                    _ => ":default",
                }.to_owned()
            } else { w.clone() };
            if let Some((_, items)) = AUTODIE_TAGS.iter().find(|(name, _)| *name == tag) {
                todo.extend(items.iter().map(|i| i.to_string()));
            }
        } else if !w.contains("::") {
            out.insert(w);
        }
    }
    out
}

/// keywords perl never lets a sub override (no prototype; perlsub "Overriding Built-in Functions").
const NON_OVERRIDABLE: &[&str] = &[
    "chop", "chomp", "defined", "delete", "do", "each", "else", "elsif", "eval", "exists", "for", "foreach", "format",
    "goto", "grep", "if", "keys", "last", "local", "m", "map", "my", "next", "no", "our", "package", "pos", "print", "printf",
    "prototype", "q", "qq", "qr", "qw", "qx", "redo", "return", "s", "say", "scalar", "sort", "split", "state", "study", "sub",
    "tr", "undef", "unless", "until", "use", "values", "while", "y", "__FILE__", "__LINE__", "__PACKAGE__", "__SUB__",
    "__DATA__", "__END__", "BEGIN", "END", "INIT", "CHECK", "UNITCHECK", "DESTROY", "AUTOLOAD", "and", "or", "not", "xor",
    "cmp", "eq", "ne", "lt", "gt", "le", "ge", "x",
];

/// functions of the `builtin::` namespace, compiled to ops (no call); `use v5.40` imports BUILTIN_BUNDLE_540.
const BUILTIN_FUNCTIONS: &[&str] = &[
    "true", "false", "is_bool", "inf", "nan", "weaken", "unweaken", "is_weak", "blessed", "refaddr", "reftype", "ceil", "floor",
    "is_tainted", "trim", "indexed", "created_as_string", "created_as_number", "stringify", "export_lexically", "load_module",
];
const BUILTIN_BUNDLE_540: &[&str] = &[
    "true", "false", "weaken", "unweaken", "is_weak", "blessed", "refaddr", "reftype", "ceil", "floor", "is_tainted", "trim",
    "stringify", "created_as_string", "created_as_number", "load_module",
];

/// modules whose `use` enables `strict` (with its `subs` stricture) in the importing scope.
const STRICT_MODULES: &[&str] = &[
    "strict", "Moose", "Moose::Role", "Moo", "Moo::Role", "Mouse", "Mouse::Role", "Mo", "Mojo::Base", "Mojolicious::Lite",
    "Test2::V0", "Test::Most", "Test::Modern", "Modern::Perl", "common::sense", "strictures", "Dancer", "Dancer2",
    "Role::Tiny", "Object::Pad", "Test2::Bundle::Extended", "Test2::Bundle::More",
];
/// builtins whose first argument may be a bareword filehandle or dirhandle (`open(FH, …)`, `close FH`).
const FILEHANDLE_BUILTINS: &[&str] = &[
    "open", "close", "binmode", "eof", "fileno", "flock", "seek", "sysseek", "tell", "truncate", "select", "opendir",
    "readdir", "rewinddir", "telldir", "seekdir", "closedir", "read", "sysread", "syswrite", "write", "getc", "stat",
    "lstat", "chdir", "send", "recv", "socket", "bind", "connect", "listen", "accept", "shutdown", "getsockopt",
    "setsockopt", "getpeername", "getsockname", "ioctl", "fcntl", "sysopen", "pipe", "socketpair", "readline", "format",
];
/// builtins taking two handles (`pipe(R, W)`, `socketpair(A, B, …)`, `accept(NEW, LISTEN)`).
const TWO_HANDLE_BUILTINS: &[&str] = &["pipe", "socketpair", "accept"];

/// a bareword term is a call of a sub (toke.c: a bareword that names a known sub is a call; under
/// `use strict` any other bareword term is an error, so in strict code every bareword term is one): the subs
/// declared earlier in the file, the names of explicit import lists (`use Foo qw(bar)`), and from the first
/// `use strict` (or a module that enables it, `use v5.12`+) every bareword term; constants of the file
/// (`use constant NAME`) are inlined by perl, no call.
#[derive(Default)]
struct BarewordContext {
    strict_from: Option<usize>,
    known: std::collections::HashMap<String, Vec<(usize, Option<String>)>>,
    constants: std::collections::HashSet<String>,
    /// packages the file loads (`use Foo`) or declares: known to perl when the file is compiled.
    packages: std::collections::HashSet<String>,
    /// builtin functions imported into the file (`use builtin qw(blessed)`, `use v5.40`).
    builtins: std::collections::HashSet<String>,
    /// names imported by explicit lists (`use Time::HiRes qw(time)`, `use subs qw(open)`): an imported sub
    /// overrides the builtin of its name; `*CORE::GLOBAL::NAME` assigned in the file overrides it everywhere.
    imported: std::collections::HashMap<String, Vec<(usize, Option<String>)>>,
    core_global: std::collections::HashMap<String, usize>,
    /// the first import by tag (`qw(:sql_types)`): from there an all-capitals bareword term is an imported
    /// constant sub (DBI's `SQL_INTEGER`), which perl calls.
    tags_from: Option<usize>,
    /// packages the file declares (`package Foo;`): their subs are the file's own.
    declared: std::collections::HashSet<String>,
    /// `use autodie` / `use Fatal LIST`: the builtins replaced by subs, with the lines of their lexical scope
    /// (to the end of the enclosing block, or to a `no autodie`).
    autodie: Vec<(usize, usize, std::collections::HashSet<String>)>,
    /// names assigned to a glob in a BEGIN block (`*lock = sub { 0 }`).
    begin_globs: std::collections::HashSet<String>,
    /// lines where `no strict` (subs) applies.
    no_strict: Vec<(usize, usize)>,
    /// `use feature 'fc'` / `no feature 'fc'` (and `evalbytes`, bundles, `use v5.16`): (name, first line, last
    /// line of the enclosing block, on).
    feature_events: Vec<(String, usize, usize, bool)>,
}

impl BarewordContext {
    fn scan(root: Node, source: &[u8]) -> Self {
        let mut ctx = BarewordContext::default();
        let text = |n: Node| n.utf8_text(source).unwrap_or("").to_owned();
        // the package each `use` statement and BEGIN block is in (imports go to that package)
        fn package_map(node: Node, source: &[u8], package: &mut String, out: &mut std::collections::HashMap<usize, String>) {
            for child in named(node) {
                match child.kind() {
                    "package_statement" | "class_statement" => {
                        let name = field(child, "name").and_then(|n| n.utf8_text(source).ok()).map(normalize_package).unwrap_or_default();
                        match named(child).into_iter().find(|n| n.kind() == "block") {
                            Some(block) => package_map(block, source, &mut name.clone(), out),
                            None => *package = name,
                        }
                    }
                    "use_statement" | "phaser_statement" => {
                        out.insert(child.start_byte(), package.clone());
                        package_map(child, source, &mut package.clone(), out);
                    }
                    "block" | "block_statement" => package_map(child, source, &mut package.clone(), out),
                    _ => package_map(child, source, package, out),
                }
            }
        }
        let mut packages_at = std::collections::HashMap::new();
        package_map(root, source, &mut "main".to_owned(), &mut packages_at);
        let package_of = |n: Node| packages_at.get(&n.start_byte()).cloned().unwrap_or_else(|| "main".to_owned());
        // `*CORE::GLOBAL::NAME = …` overrides NAME for code compiled after it ran: an assignment in a BEGIN block
        // (one in the file's run-time code, `*CORE::GLOBAL::caller = \&f` in Sub::Uplevel, does not apply to
        // the file itself)
        let mut todo = vec![root];
        while let Some(n) = todo.pop() {
            if n.kind() == "phaser_statement" && n.child(0).is_some_and(|k| text(k) == "BEGIN") {
                let pkg = package_of(n);
                // `*NAME = sub { … }` / `*NAME = \&f` run in a BEGIN block define the sub NAME for the code
                // compiled after it (AnyEvent::Util: `*portable_pipe = sub () { … }`, then `portable_pipe` bare)
                let mut inner = vec![n];
                while let Some(m) = inner.pop() {
                    // `BEGIN { use_ok('Module', LIST) }` (Test::More) loads and imports like `use Module LIST`
                    if matches!(m.kind(), "function_call_expression" | "ambiguous_function_call_expression")
                        && field(m, "function").is_some_and(|f| text(f) == "use_ok") {
                        let mut strings = Vec::new();
                        let mut todo: Vec<Node> = field(m, "arguments").into_iter().collect();
                        while let Some(a) = todo.pop() {
                            match a.kind() {
                                "string_literal" | "interpolated_string_literal" | "quoted_word_list" | "bareword" | "function" => strings.push((a.start_byte(), a.kind(), text(a))),
                                _ => todo.extend(named(a)),
                            }
                        }
                        strings.sort();
                        let mut words = strings.iter().flat_map(|(_, kind, t)| import_symbols(kind, t));
                        if let Some(module) = words.next() {
                            let names: Vec<String> = words.collect();
                            let defaults = DEFAULT_OVERRIDES.iter().chain(DEFAULT_EXPORTS.iter()).filter(|(x, _)| *x == module)
                                .flat_map(|(_, n)| n.iter().map(|s| s.to_string()));
                            let all: Vec<String> = if names.is_empty() { defaults.collect() } else { names };
                            for w in all {
                                ctx.known.entry(w.clone()).or_default().push((line(m), Some(pkg.clone())));
                                ctx.imported.entry(w).or_default().push((line(m), Some(pkg.clone())));
                            }
                        }
                    }
                    // `Module->import(LIST)` run in a BEGIN block imports the names of a literal LIST
                    // (Memoize::Expire: `BEGIN { eval { require Time::HiRes }; unless ($@) { Time::HiRes->import('time') } }`)
                    if m.kind() == "method_call_expression" && field(m, "method").is_some_and(|x| text(x) == "import")
                        && field(m, "invocant").is_some_and(|i| i.kind() == "bareword") {
                        if let Some(args) = field(m, "arguments") {
                            let mut todo = vec![args];
                            while let Some(a) = todo.pop() {
                                match a.kind() {
                                    "string_literal" | "interpolated_string_literal" | "quoted_word_list" => {
                                        for w in import_symbols(a.kind(), &text(a)) {
                                            let w = w.trim_start_matches('&').to_owned();
                                            ctx.known.entry(w.clone()).or_default().push((line(m), Some(pkg.clone())));
                                            ctx.imported.entry(w).or_default().push((line(m), Some(pkg.clone())));
                                        }
                                    }
                                    _ => todo.extend(named(a)),
                                }
                            }
                        }
                    }
                    if m.kind() == "assignment_expression" {
                        if let Some(glob) = field(m, "left").filter(|l| l.kind() == "glob") {
                            let name = text(glob).trim_start_matches('*').trim().to_owned();
                            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                                ctx.begin_globs.insert(name.clone());
                                ctx.known.entry(name).or_default().push((line(m), Some(pkg.clone())));
                            }
                        }
                    }
                    inner.extend(named(m));
                }
                // `*CORE::GLOBAL::NAME = …` / `*{"CORE::GLOBAL::NAME"} = …` assigned in the block (an assignment,
                // not a mention, `# … *CORE::GLOBAL::require` in a comment of t/op/override.t)
                let mut inner = vec![n];
                while let Some(m) = inner.pop() {
                    if m.kind() == "assignment_expression" {
                        if let Some(glob) = field(m, "left").filter(|l| l.kind() == "glob") {
                            let t = text(glob);
                            if let Some(rest) = t.split("CORE::GLOBAL::").nth(1) {
                                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                                if !name.is_empty() {
                                    let entry = ctx.core_global.entry(name).or_insert(line(m));
                                    *entry = (*entry).min(line(m));
                                }
                            }
                        }
                    }
                    inner.extend(named(m));
                }
                continue;
            }
            todo.extend(named(n));
        }
        let mut autodie_events = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let at = line(node);
            match node.kind() {
                "subroutine_declaration_statement" | "method_declaration_statement" => {
                    if let Some(name) = field(node, "name") {
                        let name = text(name);
                        let base = name.rsplit("::").next().unwrap_or(&name).to_owned();
                        ctx.known.entry(base).or_default().push((at, None));
                    }
                }
                "use_version_statement" => {
                    // the minor version of `use v5.36` / `use 5.036` / `use 5.36.0` (decimal: three digits, right-padded)
                    let version = field(node, "version").map(text).unwrap_or_default();
                    let v = version.trim_start_matches('v');
                    let mut parts = v.split('.');
                    let major_five = parts.next() == Some("5");
                    let second = parts.next().unwrap_or("");
                    let minor = if version.starts_with('v') || v.matches('.').count() > 1 {
                        second.parse::<u32>().ok()
                    } else {
                        let digits: String = second.chars().chain("000".chars()).take(3).collect();
                        digits.parse::<u32>().ok()
                    };
                    // `use v5.12` (5.11 and later) enables strict
                    if major_five && minor.is_some_and(|m| m >= 11) {
                        ctx.strict_from = Some(ctx.strict_from.map_or(at, |l| l.min(at)));
                    }
                    // `use v5.16` and later enable `fc` and `evalbytes`
                    if major_five && minor.is_some_and(|m| m >= 16) {
                        let end = node.parent().map(end_line).unwrap_or(usize::MAX);
                        for k in ["fc", "evalbytes"] {
                            ctx.feature_events.push((k.to_owned(), at, end, true));
                        }
                    }
                    // `use v5.40` and later import the :5.40 builtin bundle
                    if major_five && minor.is_some_and(|m| m >= 40) {
                        ctx.builtins.extend(BUILTIN_BUNDLE_540.iter().map(|b| b.to_string()));
                    }
                }
                // `require Foo` loads a package (`require vmsish; import vmsish;`)
                "require_expression" => {
                    if let Some(module) = named(node).into_iter().find(|n| matches!(n.kind(), "bareword" | "package")) {
                        ctx.packages.insert(normalize_package(&text(module)));
                    }
                }
                "package_statement" | "class_statement" => {
                    if let Some(name) = field(node, "name") {
                        ctx.packages.insert(normalize_package(&text(name)));
                        ctx.declared.insert(normalize_package(&text(name)));
                    }
                }
                "use_statement" => {
                    let pkg = package_of(node);
                    let module = field(node, "module").map(text).unwrap_or_default();
                    ctx.packages.insert(module.clone());
                    let whole = text(node);
                    if STRICT_MODULES.contains(&module.as_str()) && whole.trim_start().starts_with("use") {
                        ctx.strict_from = Some(ctx.strict_from.map_or(at, |l| l.min(at)));
                    }
                    // `no strict` / `no strict 'subs'` turns strict subs off to the end of its block
                    let strict_args = whole.splitn(2, module.as_str()).nth(1).unwrap_or("");
                    if module == "strict" && whole.trim_start().starts_with("no") && (strict_args.trim().trim_end_matches(';').trim().is_empty() || strict_args.contains("subs")) {
                        ctx.no_strict.push((at, node.parent().map(end_line).unwrap_or(usize::MAX)));
                    }
                    let args = whole.splitn(2, module.as_str()).nth(1).unwrap_or("");
                    // the import list: the words of its strings and `qw` lists (not the code of `use overload … sub {…}`)
                    let mut strings = Vec::new();
                    let mut todo: Vec<Node> = named(node).into_iter().filter(|n| Some(*n) != field(node, "module")).collect();
                    while let Some(n) = todo.pop() {
                        match n.kind() {
                            "anonymous_subroutine_expression" | "block" => {}
                            "string_literal" | "interpolated_string_literal" | "quoted_word_list" => strings.push((n.kind(), text(n))),
                            _ => todo.extend(named(n)),
                        }
                    }
                    let words: Vec<String> = strings
                        .iter()
                        .flat_map(|(kind, t)| import_symbols(kind, t))
                        .filter(|w| !w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()) && w != "qw")
                        .map(|w| w.trim_start_matches('&').to_owned())
                        .collect();
                    // modules that override builtins on import: the bignum pragmas set `*CORE::GLOBAL::hex`
                    // and `oct` (bigint.pm import), the by-name modules export their builtins by default
                    if matches!(module.as_str(), "bigint" | "bignum" | "bigrat" | "bigfloat") && whole.trim_start().starts_with("use") {
                        for name in ["hex", "oct"] {
                            let entry = ctx.core_global.entry(name.to_owned()).or_insert(at);
                            *entry = (*entry).min(at);
                        }
                    }
                    // the default exports of common modules perl knows as subs when it compiles the file
                    if let Some((_, names)) = DEFAULT_EXPORTS.iter().find(|(m, _)| *m == module) {
                        let empty_list = args.trim_start().trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '_' || c == 'v').trim_start().starts_with("()");
                        if words.iter().all(|w| w.starts_with(':') || w == "tests" || w == "no_plan" || w == "skip_all") && !empty_list && whole.trim_start().starts_with("use") {
                            for name in names.iter() {
                                ctx.known.entry(name.to_string()).or_default().push((at, Some(pkg.clone())));
                                ctx.imported.entry(name.to_string()).or_default().push((at, Some(pkg.clone())));
                            }
                        }
                    }
                    if let Some((_, names)) = DEFAULT_OVERRIDES.iter().find(|(m, _)| *m == module) {
                        let empty_list = args.trim_start().trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '_' || c == 'v').trim_start().starts_with("()");
                        if words.is_empty() && !empty_list && whole.trim_start().starts_with("use") {
                            for name in names.iter() {
                                ctx.imported.entry(name.to_string()).or_default().push((at, Some(pkg.clone())));
                            }
                        }
                    }
                    if module == "autodie" || module == "Fatal" {
                        let scope_end = node.parent().map(end_line).unwrap_or(usize::MAX);
                        let names = autodie_names(&words, module == "autodie");
                        autodie_events.push((at, scope_end, names, whole.trim_start().starts_with("no"), words.is_empty()));
                    }
                    // `use feature qw(fc)`, `use feature ':5.16'` (or a later bundle, `:all`), `no feature 'fc'`,
                    // to the end of the enclosing block
                    if module == "feature" {
                        let on = whole.trim_start().starts_with("use");
                        let bundle = args.contains(":all") || args.split(":5.").skip(1).any(|v| v.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u32>().is_ok_and(|m| m >= 16));
                        let end = node.parent().map(end_line).unwrap_or(usize::MAX);
                        for k in ["fc", "evalbytes"] {
                            if bundle || args.contains(k) {
                                ctx.feature_events.push((k.to_owned(), at, end, on));
                            }
                        }
                    }
                    if module == "builtin" {
                        if args.contains(":5.") {
                            ctx.builtins.extend(BUILTIN_BUNDLE_540.iter().map(|b| b.to_string()));
                        }
                        ctx.builtins.extend(words.iter().filter(|w| BUILTIN_FUNCTIONS.contains(&w.as_str())).cloned());
                    } else if module == "constant" {
                        // `use constant NAME => …`, `use constant { A => …, B => … }`: the names before `=>`
                        for part in args.split("=>").collect::<Vec<_>>().iter().rev().skip(1) {
                            if let Some(name) = part.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).last() {
                                ctx.constants.insert(name.to_owned());
                            }
                        }
                    } else if !STRICT_MODULES.contains(&module.as_str()) {
                        // an import tag (`use DBI qw(:sql_types)`) imports names the file does not spell
                        if words.iter().any(|w| w.starts_with(':') && w.len() > 1) {
                            ctx.tags_from = Some(ctx.tags_from.map_or(at, |l| l.min(at)));
                        }
                        // (`use feature 'try'`, `use experimental 'try'` enable syntax, they import no sub)
                        // (an all-lowercase module is a pragma, `no overloading 'cos'`, `use vmsish 'time'`, except
                        // those that export subs: `subs`, `autouse`, the bignum pragmas, threads, version)
                        let pragma = matches!(module.as_str(), "Fatal")
                            || (module.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == ':' || c == '_')
                                && !matches!(module.as_str(), "subs" | "autouse" | "bigint" | "bignum" | "bigrat" | "bigfloat" | "threads" | "threads::shared" | "version"));
                        for word in words.into_iter().filter(|_| !pragma) {
                            ctx.known.entry(word.clone()).or_default().push((at, Some(pkg.clone())));
                            ctx.imported.entry(word).or_default().push((at, Some(pkg.clone())));
                        }
                    }
                }
                _ => {}
            }
            stack.extend(named(node));
        }
        // in source order: `no autodie` ends (or, with a list, narrows) the scopes open at its line
        autodie_events.sort_by_key(|e| e.0);
        for (at, scope_end, names, no, all) in autodie_events {
            if no {
                // (the scope ends at the `no`; with a list, what the list does not name goes on from there)
                let mut rest = Vec::new();
                for scope in ctx.autodie.iter_mut().filter(|s| s.0 < at && at <= s.1) {
                    if !all {
                        let kept: std::collections::HashSet<String> = scope.2.iter().filter(|n| !names.contains(*n)).cloned().collect();
                        if !kept.is_empty() {
                            rest.push((at, scope.1, kept));
                        }
                    }
                    scope.1 = at;
                }
                ctx.autodie.extend(rest);
            } else {
                ctx.autodie.push((at, scope_end, names));
            }
        }
        ctx
    }
}

pub fn analyze(root: Node, source: &[u8]) -> Model {
    let text = String::from_utf8_lossy(source);
    let keyword_any_all = text.contains("keyword_any") || text.contains("keyword_all");
    let mut file_subs = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "subroutine_declaration_statement" {
            if let Some(name) = field(node, "name").and_then(|n| n.utf8_text(source).ok()) {
                file_subs.insert(name.rsplit("::").next().unwrap_or(name).to_owned());
            }
        }
        stack.extend(named(node));
    }
    // (package, name) of the subs the file declares, with the package each declaration is in
    fn collect_subs(node: Node, source: &[u8], package: &mut String, out: &mut std::collections::HashSet<(String, String)>) {
        for child in named(node) {
            match child.kind() {
                "package_statement" | "class_statement" => {
                    let name = field(child, "name").and_then(|n| n.utf8_text(source).ok()).map(normalize_package).unwrap_or_default();
                    match named(child).into_iter().find(|n| n.kind() == "block") {
                        Some(block) => collect_subs(block, source, &mut name.clone(), out),
                        None => *package = name,
                    }
                }
                "subroutine_declaration_statement" | "method_declaration_statement" => {
                    if let Some(name) = field(child, "name").and_then(|n| n.utf8_text(source).ok()) {
                        let (qualifier, base) = split_qualified(name);
                        out.insert((qualifier.unwrap_or_else(|| package.clone()), base));
                    }
                    collect_subs(child, source, &mut package.clone(), out);
                }
                "block" | "block_statement" => collect_subs(child, source, &mut package.clone(), out),
                _ => collect_subs(child, source, package, out),
            }
        }
    }
    let mut package_subs = std::collections::HashSet::new();
    collect_subs(root, source, &mut "main".to_owned(), &mut package_subs);
    let barewords = BarewordContext::scan(root, source);
    let mut b = Builder { source, model: Model::default(), package: "main".to_owned(), caller: None, statement_line: 1, statement_end_line: 1, keyword_any_all, lexical_subs: vec![Vec::new()], our_subs: vec![Vec::new()], file_subs, package_subs, barewords, invocant: None, built: Bindings::new(), file_built: bindings(root, source), blesses: false };
    b.statements(root);
    // packages: one per name, spanning their statements
    let mut model = b.model;
    declarations(root, source, &mut "main".to_owned(), &mut model);
    model
}

/// The strings and `qw` words of a node (not the code of anonymous subs and blocks).
fn list_words(node: Node, source: &[u8], skip: Option<Node>) -> Vec<String> {
    let mut strings = Vec::new();
    let mut todo: Vec<Node> = named(node).into_iter().filter(|n| Some(*n) != skip).collect();
    todo.reverse();
    while let Some(n) = todo.pop() {
        match n.kind() {
            "anonymous_subroutine_expression" | "block" => {}
            "string_literal" | "interpolated_string_literal" | "quoted_word_list" => strings.push((n.kind(), n.utf8_text(source).unwrap_or("").to_owned())),
            _ => {
                let mut children = named(n);
                children.reverse();
                todo.extend(children);
            }
        }
    }
    strings.iter().flat_map(|(kind, t)| import_symbols(kind, t)).collect()
}

/// the names `use constant` defines: `NAME => …` (the first), `{A => …, B => …}` (each key of the
/// top level of the hash).
fn constant_names(args: &str) -> Vec<String> {
    let args = args.trim().trim_end_matches(';').trim();
    let ident = |t: &str| {
        let t = t.trim().trim_matches(|c| c == '\'' || c == '"');
        (!t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_') && !t.starts_with(|c: char| c.is_ascii_digit())).then(|| t.to_owned())
    };
    if let Some(inner) = args.strip_prefix('{') {
        // top-level `KEY => value` pairs of the hash
        let mut out = Vec::new();
        let (mut depth, mut start, mut expect_key) = (0i32, 0usize, true);
        let bytes = inner.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'{' | b'[' | b'(' => depth += 1,
                b'}' | b']' | b')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                b',' if depth == 0 => {
                    expect_key = true;
                    start = i + 1;
                }
                b'=' if depth == 0 && bytes.get(i + 1) == Some(&b'>') => {
                    if expect_key {
                        out.extend(ident(&inner[start..i]));
                    }
                    expect_key = false;
                    i += 1;
                }
                _ => {}
            }
            i += 1;
        }
        return out;
    }
    let first = args.split("=>").next().unwrap_or("").split(',').next().unwrap_or("");
    ident(first).into_iter().collect()
}

fn module_name(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit() || c == 'v' && text[1..].starts_with(|d: char| d.is_ascii_digit()))
        && text.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':' || c == '\''))
    .then(|| normalize_package(text))
}

/// `use constant` names, `use`/`require` imports and the parents of each package (`use
/// parent/base LIST`, `use Mojo::Base 'P'` or `-base`, `@ISA = (…)`), with the package each statement is in.
fn declarations(node: Node, source: &[u8], package: &mut String, model: &mut Model) {
    let text = |n: Node| n.utf8_text(source).unwrap_or("").to_owned();
    for child in named(node) {
        match child.kind() {
            "package_statement" | "class_statement" => {
                let name = field(child, "name").map(|n| normalize_package(&text(n))).unwrap_or_default();
                match named(child).into_iter().find(|n| n.kind() == "block") {
                    Some(block) => declarations(block, source, &mut name.clone(), model),
                    None => *package = name,
                }
                continue;
            }
            "subroutine_declaration_statement" | "method_declaration_statement" | "block" | "block_statement" => {
                declarations(child, source, &mut package.clone(), model);
                continue;
            }
            "use_statement" => {
                let whole = text(child);
                let module_node = field(child, "module");
                if let Some(module) = module_node.and_then(|m| module_name(&text(m))).filter(|_| whole.trim_start().starts_with("use")) {
                    let args = whole.splitn(2, module_node.map(text).unwrap_or_default().as_str()).nth(1).unwrap_or("").to_owned();
                    let words: Vec<String> = list_words(child, source, module_node)
                        .into_iter()
                        .map(|w| w.trim_start_matches('&').to_owned())
                        .filter(|w| !w.is_empty() && !w.starts_with([':', '-', '$', '@', '%', '*', '!', '/']) && !w.starts_with(|c: char| c.is_ascii_digit()))
                        .collect();
                    let line = line(child);
                    if module == "constant" {
                        for name in constant_names(&args) {
                            model.generated.push(Generated {
                                name,
                                package: package.clone(),
                                kind: "constant",
                                line_start: line,
                                line_end: end_line(child),
                                signature: whole.lines().next().unwrap_or("").trim().to_owned(),
                            });
                        }
                    }
                    match module.as_str() {
                        "parent" | "base" => model.parents.extend(words.iter().map(|w| (package.clone(), normalize_package(w)))),
                        "Mojo::Base" => {
                            if let Some(parent) = words.first() {
                                model.parents.push((package.clone(), normalize_package(parent)));
                            } else if args.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).any(|w| w == "-base") {
                                model.parents.push((package.clone(), "Mojo::Base".to_owned()));
                            }
                        }
                        _ => {}
                    }
                    let symbols = if matches!(module.as_str(), "parent" | "base" | "constant") { Vec::new() } else { words };
                    model.imports.push(Import { module, package: package.clone(), line, kind: "use", symbols });
                }
            }
            "require_expression" => {
                if let Some(module) = named(child).into_iter().find(|n| matches!(n.kind(), "bareword" | "package")).and_then(|m| module_name(&text(m))) {
                    model.imports.push(Import { module, package: package.clone(), line: line(child), kind: "require", symbols: Vec::new() });
                }
            }
            "assignment_expression" => {
                if let Some(left) = field(child, "left") {
                    let l = text(left);
                    if l.split_whitespace().last() == Some("@ISA") {
                        if let Some(right) = field(child, "right") {
                            let mut words = list_words(right, source, None);
                            if words.is_empty() && matches!(right.kind(), "string_literal" | "interpolated_string_literal" | "quoted_word_list") {
                                words = import_symbols(right.kind(), &text(right));
                            }
                            model.parents.extend(words.into_iter().map(|w| (package.clone(), normalize_package(&w))));
                        }
                    }
                }
            }
            _ => {}
        }
        declarations(child, source, package, model);
    }
}

impl<'s> Builder<'s> {
    fn text(&self, node: Node) -> String {
        node.utf8_text(self.source).unwrap_or("").to_string()
    }

    fn note_package(&mut self, name: &str, node: Node) {
        match self.model.packages.iter_mut().find(|p| p.name == name) {
            Some(p) => {
                p.line_start = p.line_start.min(line(node));
                p.line_end = p.line_end.max(end_line(node));
            }
            None => self.model.packages.push(Package { name: name.to_owned(), line_start: line(node), line_end: end_line(node) }),
        }
    }

    /// The statements of a file or block: `package P;` changes the package for the rest.
    fn statements(&mut self, node: Node) {
        let saved = self.package.clone();
        self.lexical_subs.push(Vec::new());
        self.our_subs.push(Vec::new());
        for child in named(node) {
            // `class NAME;` / `class NAME { … }` (feature 'class') declares a package like `package`
            if matches!(child.kind(), "package_statement" | "class_statement") {
                let name = field(child, "name").map(|n| normalize_package(&self.text(n))).unwrap_or_default();
                match named(child).into_iter().find(|n| n.kind() == "block") {
                    Some(block) => {
                        let outer = std::mem::replace(&mut self.package, name.clone());
                        self.note_package(&name, child);
                        self.statements(block);
                        self.package = outer;
                    }
                    None => {
                        self.package = name.clone();
                        self.note_package(&name, child);
                    }
                }
                continue;
            }
            self.statement(child);
        }
        self.lexical_subs.pop();
        self.our_subs.pop();
        self.package = saved;
    }

    fn statement(&mut self, node: Node) {
        // `method NAME { … }` is a sub of the class
        if matches!(node.kind(), "subroutine_declaration_statement" | "method_declaration_statement") {
            self.sub_declaration(node);
            return;
        }
        if node.kind() == "comment" || node.kind() == "pod" {
            return;
        }
        let saved = (self.statement_line, self.statement_end_line);
        // perl reduces a statement when it reads the token after it, its `;` or the `}` closing the block, and a
        // list operator call without parentheses (`EV::timer $a, $b` before `}`) takes that line (toke.c CopLINE of
        // PL_curcop: copline is not set by such a call)
        let mut end = end_line(node);
        let mut next = node.next_sibling();
        while next.is_some_and(|n| n.kind() == "comment") {
            next = next.and_then(|n| n.next_sibling());
        }
        if let Some(next) = next.filter(|n| matches!(n.kind(), ";" | "}")) {
            end = end.max(line(next));
        }
        (self.statement_line, self.statement_end_line) = (line(node), end);
        if self.caller.is_none() {
            let package = self.package.clone();
            self.note_package(&package, node);
        }
        self.walk(node);
        (self.statement_line, self.statement_end_line) = saved;
    }

    fn sub_declaration(&mut self, node: Node) {
        let Some(name) = field(node, "name") else {
            self.walk(node);
            return;
        };
        let full = self.text(name);
        // `our sub f` makes later `sub f { … }` of its scope subs of its package (a lexical alias)
        if node.child(0).is_some_and(|c| c.kind() == "our") {
            let package = self.package.clone();
            if let Some(scope) = self.our_subs.last_mut() {
                scope.push((full.clone(), package));
            }
        }
        // `sub f;` only declares the name (no sub is defined); `my sub f;` declares the lexical name
        let Some(body) = field(node, "body") else {
            if field(node, "lexical").is_some() {
                if let Some(scope) = self.lexical_subs.last_mut() {
                    scope.push(full.clone());
                }
            }
            return;
        };
        // `sub BEGIN { … }` (END, INIT, CHECK, UNITCHECK) is a special block, not a sub of the package
        if matches!(full.as_str(), "BEGIN" | "END" | "INIT" | "CHECK" | "UNITCHECK") {
            self.statements(body);
            return;
        }
        // `my sub f` / `state sub f` is lexical: not a sub of the package, and a call of `f` in its scope
        // calls the pad entry (no named call for the compiler)
        if field(node, "lexical").is_some() {
            if let Some(scope) = self.lexical_subs.last_mut() {
                scope.push(full.clone());
            }
            self.statements(body);
            return;
        }
        let our = self.our_subs.iter().rev().flatten().find(|(n, _)| *n == full).map(|(_, p)| p.clone());
        let (package, base) = match split_qualified(&full) {
            (Some(p), b) => (p, b),
            (None, b) => (our.unwrap_or_else(|| self.package.clone()), b),
        };
        self.note_package(&package, node);
        let signature = self.text(node).lines().next().unwrap_or("").trim().to_string();
        let attributes = field(node, "attributes")
            .map(|attrs| {
                named(attrs)
                    .into_iter()
                    .filter(|a| a.kind() == "attribute")
                    .filter_map(|a| {
                        let name = field(a, "name").map(|n| self.text(n))?;
                        let value = field(a, "value").map(|v| self.text(v).trim().to_owned()).filter(|v| !v.is_empty());
                        Some((name, value))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let constructs = self.invocant_of(body).and_then(|class| constructs(body, self.source, &class));
        self.model.subs.push(Sub { name: base, package, line_start: line(node), line_end: end_line(node), signature, attributes, constructs });
        let index = self.model.subs.len() - 1;
        let saved = self.caller.replace(index);
        // the default values of a signature are code of the sub (`sub t ($p = t018 222) { … }`)
        if let Some(signature) = named(node).into_iter().find(|n| n.kind() == "signature") {
            let lines = (self.statement_line, self.statement_end_line);
            (self.statement_line, self.statement_end_line) = (line(signature), end_line(signature));
            for parameter in named(signature) {
                if let Some(default) = field(parameter, "default") {
                    self.walk(default);
                }
            }
            (self.statement_line, self.statement_end_line) = lines;
        }
        // a method that blesses its receiver into another class: `*bless` among the keys its objects get
        let own = self.invocant_of(body);
        let turned = own.as_deref().is_some_and(|v| blessed_again(body, self.source, v))
            || blessed_again(body, self.source, "shift") || blessed_again(body, self.source, "$_[0]");
        if turned {
            self.model.fields.push((self.package.clone(), "*bless".to_owned(), None));
        }
        let own = own.filter(|_| !turned);
        let invocant = std::mem::replace(&mut self.invocant, own);
        let built = std::mem::replace(&mut self.built, bindings(body, self.source));
        let blessing = self.text(body).contains("bless");
        let blesses = std::mem::replace(&mut self.blesses, blessing);
        self.statements(body);
        self.blesses = blesses;
        self.built = built;
        self.invocant = invocant;
        self.caller = saved;
    }

    /// a constant hash key.
    fn key(&self, node: Node) -> Option<String> {
        let text = self.text(node);
        match node.kind() {
            "autoquoted_bareword" => Some(text.trim().to_owned()),
            "string_literal" => Some(text.trim_matches('\'').to_owned()),
            _ => None,
        }
    }

    /// `$x->{key} = value` and `%$x = …`.
    fn note_field(&mut self, node: Node) {
        let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else { return };
        let of_scalar = |n: Node| named(n).into_iter().next().is_some_and(|s| s.kind() == "scalar");
        let written: String = self.text(left).split_whitespace().collect();
        if written.starts_with("%$") || written.starts_with("%{$") || written.starts_with("@{$") || written.starts_with("@$") {
            self.model.fields.push((self.package.clone(), "*".to_owned(), None));
        } else if left.kind() == "hash_element_expression" && of_scalar(left) && written.contains("->") {
            let key = field(left, "key").and_then(|k| self.key(k));
            let plain = field(node, "operator").is_none_or(|o| matches!(self.text(o).trim(), "=" | "//=" | "||="));
            let value = construction(right, self.source).filter(|_| plain && key.is_some());
            self.model.fields.push((self.package.clone(), key.unwrap_or_else(|| "*".to_owned()), value.map(|(c, s)| (normalize_package(&c), s))));
        }
    }

    /// the pairs of a hash in a sub that blesses; a list put in it (`%args`, `@_`) writes any key that
    /// does not come after it.
    fn note_hash(&mut self, node: Node) {
        let items = named(node).into_iter().next().map_or(Vec::new(), |l| if l.kind() == "list_expression" { named(l) } else { vec![l] });
        let mut pairs: Vec<(String, Option<(String, String)>)> = Vec::new();
        let mut k = 0;
        while k < items.len() {
            match (self.key(items[k]), items.get(k + 1)) {
                (Some(key), Some(value)) if !matches!(value.kind(), "array" | "hash") => {
                    pairs.push((key, construction(*value, self.source)));
                    k += 2;
                }
                _ => {
                    pairs.clear();
                    pairs.push(("*".to_owned(), None));
                    k += 1;
                }
            }
        }
        for (key, value) in pairs {
            self.model.fields.push((self.package.clone(), key, value.map(|(c, s)| (normalize_package(&c), s))));
        }
    }

    /// `$_` in the block of `map`/`grep`/`first`… over a list of objects of one constructor.
    fn topic(&self, node: Node) -> Option<(String, String)> {
        let mut n = node;
        let list = loop {
            let parent = n.parent()?;
            match parent.kind() {
                "map_grep_expression" if field(parent, "callback") == Some(n) => break field(parent, "list")?,
                "for_statement" | "foreach_statement" | "anonymous_subroutine_expression" | "subroutine_declaration_statement" => return None,
                _ => n = parent,
            }
        };
        let mut items = vec![list];
        while items.iter().any(|i| matches!(i.kind(), "parenthesized_expression" | "list_expression")) {
            items = items.into_iter().flat_map(|i| if matches!(i.kind(), "parenthesized_expression" | "list_expression") { named(i) } else { vec![i] }).collect();
        }
        let mut built = items.into_iter().map(|i| construction(i, self.source));
        let first = built.next()??;
        built.all(|b| b.as_ref() == Some(&first)).then_some(first)
    }

    /// `$x` of a first statement `my $x = shift;` (`shift()`, `shift @_`, `$_[0]`) or
    /// `my ($x, …) = @_;`, when no later statement re-binds `$x` (a declaration of it, or an assignment whose left side
    /// names `$x` itself rather than through `->`, `{` or `[`).
    fn invocant_of(&self, body: Node) -> Option<String> {
        let text = self.text(body);
        let inner = text.trim().strip_prefix('{')?.trim_start();
        let (first, rest) = inner.split_once(';')?;
        let first: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
        let first = first.strip_prefix("my ")?;
        let (left, right) = first.split_once('=')?;
        let (left, right) = (left.trim(), right.trim());
        let var = if let Some(list) = left.strip_prefix('(').and_then(|l| l.strip_suffix(')')) {
            if right != "@_" {
                return None;
            }
            list.split(',').next()?.trim().to_owned()
        } else {
            if !matches!(right, "shift" | "shift()" | "shift @_" | "shift(@_)" | "$_[0]") {
                return None;
            }
            left.to_owned()
        };
        let name = var.strip_prefix('$')?;
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let names_var = |t: &str| {
            t.match_indices(var.as_str()).any(|(i, _)| {
                let after = t[i + var.len()..].chars().next();
                !after.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '{' || c == '[')
            })
        };
        for statement in rest.split(';') {
            if !statement.contains(var.as_str()) {
                continue;
            }
            for decl in ["my", "our", "local", "state"] {
                let words: Vec<&str> = statement.split(|c: char| c.is_whitespace() || c == '(').filter(|w| !w.is_empty()).collect();
                if words.windows(2).any(|w| w[0] == decl && w[1].trim_end_matches([',', ')']) == var) {
                    return None;
                }
            }
            let bytes = statement.as_bytes();
            for (i, _) in statement.match_indices('=') {
                let prev = if i > 0 { bytes[i - 1] } else { b' ' };
                let next = bytes.get(i + 1).copied().unwrap_or(b' ');
                if matches!(prev, b'=' | b'!' | b'<' | b'>' | b'~') || matches!(next, b'=' | b'~' | b'>') {
                    continue;
                }
                if names_var(&statement[..i]) {
                    return None;
                }
            }
        }
        Some(var)
    }

    fn site(&mut self, name: String, package: Option<String>, kind: &'static str, dynamic: bool, node: Node) {
        if name.is_empty() {
            return;
        }
        let p = node.start_position();
        self.model.sites.push(Site {
            name,
            package,
            kind,
            dynamic,
            current: self.package.clone(),
            line: p.row + 1,
            col: p.column,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            statement_line: self.statement_line,
            statement_end_line: self.statement_end_line,
            caller: self.caller,
            self_invocant: false,
            constructed: None,
            self_field: None,
        });
    }

    /// The name of a `function` node: (package, name, with `&`).
    fn function_name(&self, node: Node) -> (Option<String>, String, bool) {
        let text = self.text(node);
        let ampersand = text.starts_with('&');
        let text = text.trim_start_matches('&').trim().to_string();
        let text = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')).map(str::trim).map(str::to_owned).unwrap_or(text);
        let (package, name) = split_qualified(&text);
        (package, name, ampersand)
    }

    fn call(&mut self, function: Node, kind: &'static str) {
        let (package, name, ampersand) = self.function_name(function);
        // `&$code` / `&$DB::sub` calls the code in a scalar (no named sub)
        if self.text(function).trim_start_matches('&').trim_start().starts_with('$') {
            return;
        }
        // `&{ EXPR }` calls a code reference (no named sub); `CORE::length` is the builtin itself
        if self.text(function).trim_start_matches('&').trim_start().starts_with('{') {
            self.walk_children(function); // the calls inside the expression (`&{ $cb || sub { $_[0]->send } }`)
            return;
        }
        if !ampersand && package.as_deref() == Some("CORE") {
            return;
        }
        // builtin functions are ops (`builtin::blessed`, imported `blessed` under `use builtin`/`use v5.40`), and
        // utf8::native_to_unicode / unicode_to_native compile to their argument on ASCII platforms
        if !ampersand && kind == "call" {
            let builtin = match package.as_deref() {
                Some("builtin") => BUILTIN_FUNCTIONS.contains(&name.as_str()),
                Some("utf8") => matches!(name.as_str(), "native_to_unicode" | "unicode_to_native"),
                None => self.barewords.builtins.contains(&name),
                _ => false,
            };
            if builtin {
                return;
            }
        }
        // the grammar reads the feature keywords as keywords only in the feature's forms (`field $x`,
        // `method m {`, `try {`, `given (…) {`); as a function they are subs (Test2's `field name => …`)
        // `x(…)`: the repetition operator never starts a term, so a function named `x` is a sub
        if package.is_none() && !ampersand && (FEATURE_KEYWORDS.contains(&name.as_str()) || (name == "x" && function.kind() == "function")) {
            self.site(name, None, kind, false, function);
            return;
        }
        if package.is_none() && self.lexical_subs.iter().any(|scope| scope.contains(&name)) {
            return; // a lexical sub
        }
        // `our sub foo` is a lexical alias of the sub of the package it was declared in, also after a
        // `package bar;` in its scope (t/op/lexsub.t `is foo, 42, 'calling our sub from another package'`)
        let package = match package {
            None => self.our_subs.iter().rev().flatten().find(|(n, _)| *n == name).map(|(_, p)| p.clone()),
            some => some,
        };
        // built-in operators are not subs unless called with `&` or qualified, or overridden: by an imported
        // sub of that name (explicit import list, `use subs`) or by `*CORE::GLOBAL::NAME`
        // `fc` and `evalbytes` are keywords only under their feature: without it `fc(…)` calls a sub
        if package.is_none() && !ampersand && matches!(name.as_str(), "fc" | "evalbytes") && !self.feature_on(&name, line(function)) {
            self.site(name, None, kind, false, function);
            return;
        }
        // (`lock` is a weak keyword: any sub named lock overrides it, toke.c "generalizable kludge")
        let weak = name == "lock" && self.weak_lock(line(function));
        if package.is_none() && !ampersand && !weak && KEYWORDS.contains(&name.as_str()) {
            let at = line(function);
            if NON_OVERRIDABLE.contains(&name.as_str()) {
                return;
            }
            // (an imported sub wins over CORE::GLOBAL, toke.c `GvIMPORTED_CV`: `use bigint qw(hex oct)`)
            let imported = self.imported(&name, at) || self.autodie(&name, at);
            if !imported && self.barewords.core_global.get(&name).is_some_and(|l| *l <= at) {
                self.site(name, Some("CORE::GLOBAL".to_owned()), kind, false, function);
                return;
            }
            if !imported {
                return;
            }
        }
        if name.chars().next().is_some_and(|c| c == '$' || c == '@' || c == '%') {
            return; // `&$code(...)`: a code reference, not a named sub
        }
        self.site(name, package, kind, false, function);
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "subroutine_declaration_statement" | "method_declaration_statement" => {
                self.sub_declaration(node);
                return;
            }
            // `field $x :reader :writer` (feature 'class') generates the methods `x` and `set_x`
            // (`:reader(NAME)`, `:writer(NAME)` name them; one leading underscore of the field name is dropped)
            "variable_declaration" if node.child(0).is_some_and(|c| self.text(c) == "field") => {
                if let (Some(var), Some(attrs)) = (field(node, "variable"), field(node, "attributes")) {
                    let var_text = self.text(var);
                    let base = var_text.trim_start_matches(['$', '@', '%']);
                    let base = base.strip_prefix('_').unwrap_or(base).to_owned();
                    for attr in named(attrs).into_iter().filter(|a| a.kind() == "attribute") {
                        let name = field(attr, "name").map(|n| self.text(n)).unwrap_or_default();
                        let value = field(attr, "value").map(|v| self.text(v).trim().to_owned()).filter(|v| !v.is_empty());
                        let method = match name.as_str() {
                            "reader" => value.unwrap_or_else(|| base.clone()),
                            "writer" => value.unwrap_or_else(|| format!("set_{base}")),
                            _ => continue,
                        };
                        let package = self.package.clone();
                        let signature = self.text(node).lines().next().unwrap_or("").trim().to_string();
                        self.model.subs.push(Sub { name: method, package, line_start: line(node), line_end: end_line(node), signature, attributes: Vec::new(), constructs: None });
                    }
                }
            }
            // `my $x : shared` / `my ($a, @b) : Attr`: perl applies the attributes of a `my`/`state` variable
            // at run time by `attributes->import(PACKAGE, \$x, ATTRS)`, one call per variable (attributes.pm)
            "variable_declaration" if node.child(0).is_some_and(|c| matches!(self.text(c).as_str(), "my" | "state"))
                && field(node, "attributes").is_some() => {
                let attrs = field(node, "attributes").unwrap();
                let mut cursor = node.walk();
                let count = node.children_by_field_name("variables", &mut cursor).count().max(usize::from(field(node, "variable").is_some()));
                for _ in 0..count {
                    self.site("import".to_owned(), Some("attributes".to_owned()), "method", false, attrs);
                }
            }
            "package_statement" => return,
            // a BEGIN/END/INIT/CHECK/UNITCHECK block runs on its own (at compile time, at exit…): its code
            // belongs to no sub, also when written inside one (lib/bytes.pm `sub chr { BEGIN { import() } … }`)
            "phaser_statement" if self.caller.is_some() => {
                let saved = self.caller.take();
                self.walk_children(node);
                self.caller = saved;
                return;
            }
            // a bare block: its own package scope
            "block_statement" => {
                let saved = (self.statement_line, self.statement_end_line);
                self.statements(node);
                (self.statement_line, self.statement_end_line) = saved;
                return;
            }
            // a branch under a literal condition never runs and perl drops it (`if (0) { … }`, `… if 0`)
            "conditional_statement" | "elsif" if self.literal_condition(node).is_some() => {
                let saved = (self.statement_line, self.statement_end_line);
                (self.statement_line, self.statement_end_line) = (line(node), end_line(node));
                let runs = self.literal_condition(node).unwrap();
                for child in named(node) {
                    let is_block = Some(child) == field(node, "block");
                    let is_rest = matches!(child.kind(), "elsif" | "else");
                    if (is_block && !runs) || (is_rest && runs) {
                        continue;
                    }
                    self.walk(child);
                }
                (self.statement_line, self.statement_end_line) = saved;
                return;
            }
            // `<*.c>` is `glob('*.c')`: a call of an imported glob (`use File::DosGlob 'glob'`) or of
            // `*CORE::GLOBAL::glob`
            "fileglob_expression" => {
                let at = line(node);
                if self.barewords.core_global.get("glob").is_some_and(|l| *l <= at) {
                    self.site("glob".to_owned(), Some("CORE::GLOBAL".to_owned()), "call", false, node);
                } else if self.imported("glob", at) {
                    self.site("glob".to_owned(), None, "call", false, node);
                }
            }
            // `require 5.006`, `<FH>`, backquotes and `qx//` call their CORE::GLOBAL override (require,
            // readline, readpipe) set in a BEGIN block
            "require_version_expression" | "readline_expression" | "command_string" => {
                let name = match node.kind() {
                    "require_version_expression" => "require",
                    "readline_expression" => "readline",
                    _ => "readpipe",
                };
                if self.barewords.core_global.get(name).is_some_and(|l| *l <= line(node)) {
                    self.site(name.to_owned(), Some("CORE::GLOBAL".to_owned()), "call", false, node);
                }
            }
            // `require Foo` with `*CORE::GLOBAL::require` set in a BEGIN block calls the override
            "require_expression" if self.barewords.core_global.get("require").is_some_and(|l| *l <= line(node)) => {
                if let Some(keyword) = node.child(0) {
                    self.site("require".to_owned(), Some("CORE::GLOBAL".to_owned()), "call", false, keyword);
                }
            }
            // `s/PAT/CODE/e`: perl compiles the replacement as code (the grammar reads it as a string): parse
            // the replacement alone, in a copy of the source blanked elsewhere (same byte offsets and lines)
            "substitution_regexp" if field(node, "modifiers").is_some_and(|m| self.text(m).contains('e')) => {
                if let Some(content) = field(node, "content") {
                    self.walk(content);
                }
                if let Some(replacement) = named(node).into_iter().find(|n| n.kind() == "replacement") {
                    let (from, to) = (replacement.start_byte(), replacement.end_byte());
                    let blanked: Vec<u8> = self.source.iter().enumerate()
                        .map(|(i, b)| if (from..to).contains(&i) || *b == b'\n' { *b } else { b' ' })
                        .collect();
                    let mut parser = tree_sitter::Parser::new();
                    if parser.set_language(&crate::ts_perl::language()).is_ok() {
                        if let Some(tree) = parser.parse(&blanked, None) {
                            self.walk_children(tree.root_node());
                        }
                    }
                }
                return;
            }
            "postfix_conditional_expression" if self.literal_condition(node) == Some(false) => return,
            // `COND ? A : B` with a constant COND keeps only the branch perl compiles (`ord "A" == 193 ? … : undef`)
            "conditional_expression" if field(node, "condition").and_then(|c| self.literal_truth(c)).is_some() => {
                let truth = field(node, "condition").and_then(|c| self.literal_truth(c)).unwrap();
                if let Some(branch) = field(node, if truth { "consequent" } else { "alternative" }) {
                    self.walk(branch);
                }
                return;
            }
            // `0 && …`, `0 and …`, `1 || …`: perl folds the constant and drops the other operand
            "binary_expression" | "lowprec_logical_expression"
                if field(node, "left").and_then(|l| self.literal_truth(l)).is_some_and(|t| {
                    let op = field(node, "operator").map(|o| self.text(o)).unwrap_or_default();
                    (!t && matches!(op.as_str(), "&&" | "and")) || (t && matches!(op.as_str(), "||" | "or" | "//"))
                }) => return,
            // an elsif condition is a statement of its own for the compiler
            "elsif" => {
                let saved = (self.statement_line, self.statement_end_line);
                (self.statement_line, self.statement_end_line) = (line(node), end_line(node));
                self.walk_children(node);
                (self.statement_line, self.statement_end_line) = saved;
                return;
            }
            // `try { … } catch { … };` with Try::Tiny's (or TryCatch-like) imported `try`/`catch`/`finally`
            // and without `use feature 'try'`: calls of those subs with the blocks as code references
            "try_statement" if self.imported("try", line(node)) => {
                let mut cursor = node.walk();
                let keywords: Vec<Node> = node.children(&mut cursor).filter(|c| matches!(c.kind(), "try" | "catch" | "finally")).collect();
                for k in keywords {
                    let name = k.kind().to_owned();
                    if name == "try" || self.imported(&name, usize::MAX) {
                        self.site(name, None, "call", false, k);
                    }
                }
                let saved = (self.statement_line, self.statement_end_line);
                (self.statement_line, self.statement_end_line) = (line(node), end_line(node));
                self.walk_children(node);
                (self.statement_line, self.statement_end_line) = saved;
                return;
            }
            // nested statements carry their own line
            kind if kind.ends_with("_statement") && kind != "expression_statement" => {
                let saved = (self.statement_line, self.statement_end_line);
                (self.statement_line, self.statement_end_line) = (line(node), end_line(node));
                self.walk_children(node);
                (self.statement_line, self.statement_end_line) = saved;
                return;
            }
            "block" => {
                self.statements(node);
                return;
            }
            "function_call_expression" | "ambiguous_function_call_expression" => {
                // `has NAME => …` (Mojo::Base, Moo, Moose) in a package body generates the accessor
                // NAME at run time; the call of `has` stays a site
                if self.caller.is_none() && field(node, "function").is_some_and(|f| self.text(f) == "has") {
                    self.accessors(node);
                }
                if self.indirect_method(node) {
                    return;
                }
                // `print SAVEOUT ( $? & 127 ) …`: a capitals word, not a sub perl knows, then blanks and `(`
                // at the start of print's arguments is the filehandle
                if self.print_handle_call(node) {
                    if let Some(args) = field(node, "arguments") {
                        self.walk(args);
                    }
                    return;
                }
                // `${Pkg::NAME{$k}}` / `${NAME[0]}` is the element `$Pkg::NAME{$k}` (toke.c S_scan_ident: an
                // identifier directly followed by `{` or `[` inside `${…}`), no call of NAME
                if self.braced_element(node) {
                    if let Some(args) = field(node, "arguments") {
                        self.walk_children(args);
                    }
                    return;
                }
                if let Some(f) = field(node, "function") {
                    self.call(f, "call");
                    // `print FH LIST`: a bareword followed by a list without a comma is the
                    // filehandle of print/printf/say, not a sub
                    if matches!(self.text(f).as_str(), "print" | "printf" | "say") {
                        // (a sub perl knows is no filehandle, `print encode_utf8 sprintf …` after `use Encode`)
                        let handle = |a: &Node| {
                            a.kind() == "ambiguous_function_call_expression"
                                && field(*a, "function").is_some_and(|h| {
                                    let name = self.text(h);
                                    (!KEYWORDS.contains(&name.as_str()) || FEATURE_KEYWORDS.contains(&name.as_str()))
                                        && !self.known(&name, line(h))
                                })
                        };
                        if let Some(args) = field(node, "arguments").filter(handle) {
                            if let Some(rest) = field(args, "arguments") {
                                self.walk(rest);
                            }
                            return;
                        }
                    }
                }
                for child in named(node) {
                    if Some(child) != field(node, "function") {
                        self.walk(child);
                    }
                }
                return;
            }
            "refgen_expression" => {
                // `\&a = \&b` (refaliasing) binds the name a, no reference to a sub named a
                if node.parent().is_some_and(|p| p.kind() == "assignment_expression" && field(p, "left") == Some(node)) {
                    return;
                }
                // \&f
                if let Some(f) = named(node).into_iter().find(|n| n.kind() == "function") {
                    self.call(f, "ref");
                    return;
                }
            }
            "goto_expression" => {
                // `goto \&f` is `goto &f`
                if let Some(f) = named(node).into_iter().find(|n| n.kind() == "refgen_expression")
                    .and_then(|r| named(r).into_iter().find(|n| n.kind() == "function")) {
                    self.call(f, "goto");
                    return;
                }
                // goto &f: a tail call
                if let Some(call) = named(node).into_iter().find(|n| n.kind() == "function_call_expression") {
                    if let Some(f) = field(call, "function") {
                        self.call(f, "goto");
                    }
                    return;
                }
            }
            // `any { … } LIST` / `all { … } LIST` call List::Util's `&@` subs (operators only under the
            // keyword_any/keyword_all features)
            "anonymous_hash_expression" if self.blesses => {
                self.note_hash(node);
            }
            "map_grep_expression" => {
                if let Some(keyword) = node.child(0).filter(|k| matches!(self.text(*k).as_str(), "any" | "all")) {
                    if !self.keyword_any_all {
                        let name = self.text(keyword);
                        self.site(name, None, "call", false, keyword);
                    }
                }
            }
            "sort_expression" => {
                if let Some(cb) = field(node, "callback").filter(|c| c.kind() == "function") {
                    // `sort(NAME(LIST))` sorts what the call returns (perlfunc sort), `sort NAME LIST` compares
                    let parenthesized = self.text(node).trim_start_matches("sort").trim_start().starts_with('(');
                    let called = parenthesized && field(node, "list").is_some_and(|l| l.start_byte() == cb.end_byte() || self.text(l).starts_with('('));
                    self.call(cb, if called { "call" } else { "sort" });
                    if let Some(list) = field(node, "list") {
                        self.walk(list);
                    }
                    return;
                }
            }
            // a named unary/nullary builtin overridden by an imported sub or `*CORE::GLOBAL::NAME`
            "func0op_call_expression" | "func1op_call_expression" if self.overridden_builtin(node).is_some() => {
                let (name, package) = self.overridden_builtin(node).unwrap();
                if let Some(op) = node.child(0) {
                    self.site(name, package, "call", false, op);
                }
                self.walk_children(node);
                return;
            }
            // `undef &f` / `undef(&f)` frees the sub's body, no call
            "undef_expression" => {
                let mut arg = named(node).into_iter().next();
                while let Some(a) = arg.filter(|a| a.kind() == "parenthesized_expression") {
                    arg = named(a).into_iter().next();
                }
                if arg.is_some_and(|a| a.kind() == "function_call_expression" && self.text(a).starts_with('&') && field(a, "arguments").is_none()) {
                    return;
                }
            }
            "func1op_call_expression" => {
                // `defined &f`, `exists &f` test the sub, they do not call it
                let text = self.text(node);
                // (`lock &f` locks the sub, no call)
                if text.starts_with("defined") || text.starts_with("exists") || text.starts_with("lock") {
                    if named(node).iter().all(|c| c.kind() == "function_call_expression" && self.text(*c).starts_with('&')) {
                        return;
                    }
                }
            }
            "method_call_expression" => {
                let invocant = field(node, "invocant");
                let method = field(node, "method").map(|m| self.text(m)).unwrap_or_default();
                // `$obj->&name(…)` calls the sub name (lexical or of the package) with $obj, no dispatch
                let amper = field(node, "method").is_some_and(|m| {
                    self.source[..m.start_byte()].iter().rev().find(|b| !b.is_ascii_whitespace()) == Some(&b'&')
                });
                if amper || method.starts_with('&') {
                    if let Some(m) = field(node, "method") {
                        self.call(m, "call");
                    }
                    for child in named(node) {
                        if Some(child) != field(node, "method") {
                            self.walk(child);
                        }
                    }
                    return;
                }
                // `resolver->resolve(…)` where `resolver` is a sub perl knows (declared in the file or imported)
                // and not a package: a call of `resolver`, then a method on its result (toke.c: a bareword before `->`
                // names a class unless a sub of that name exists)
                // `Slim::Utils::OSDetect::getOS->m`: a qualified name of a loaded package whose last segment
                // is a function name (lower case first), not a class
                let sub_invocant = invocant.filter(|i| i.kind() == "bareword").is_some_and(|i| {
                    let name = self.text(i);
                    match split_qualified(&name) {
                        // (a package the file declares has the subs the file defines: `DBD::SQLite::st->m` in
                        // DBD/SQLite.pm names the class `st`)
                        // (a function-like name, camelCase or with `_` or longer than a DBI handle class
                        // `::st`/`::db`/`::dr`, also when the package is loaded by another file:
                        // `Slim::Networking::Async::HTTP::cookie_jar->add_cookie_header`)
                        (Some(package), base) => {
                            base.starts_with(|c: char| c.is_ascii_lowercase())
                                && (self.barewords.packages.contains(&normalize_package(&package))
                                    || base.len() > 3 || base.contains('_') || base.chars().any(|c| c.is_ascii_uppercase()))
                                && !self.barewords.packages.contains(&normalize_package(&name))
                                && (!self.barewords.declared.contains(&normalize_package(&package)) || self.file_subs.contains(&base))
                        }
                        (None, _) => !self.barewords.packages.contains(&name)
                            && (self.file_subs.contains(&name) || self.known(&name, line(i))),
                    }
                });
                if sub_invocant {
                    if let Some(i) = invocant {
                        self.call(i, "call");
                    }
                }
                let (class, dynamic) = match invocant {
                    Some(_) if sub_invocant => (None, true),
                    Some(i) if i.kind() == "bareword" => (Some(normalize_package(&self.text(i))), false),
                    Some(i) if self.text(i) == "__PACKAGE__" => (Some(self.package.clone()), false),
                    _ => (None, true),
                };
                // `$x->SUPER::m`, `$x->P::m`: dispatch from a named package, kept as qualifier
                let (qualifier, name) = split_qualified(&method);
                let qualified = qualifier.clone();
                let (class, dynamic) = match qualifier {
                    Some(p) => (Some(p), true),
                    None => (class, dynamic),
                };
                if let Some(m) = field(node, "method") {
                    if !name.is_empty() && name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') {
                        let own = class.is_none()
                            && invocant.is_some_and(|i| self.invocant.as_deref() == Some(self.text(i).trim()));
                        let self_field = invocant.filter(|i| i.kind() == "hash_element_expression" && qualified.is_none()).and_then(|i| {
                            let of = named(i).into_iter().next().filter(|s| s.kind() == "scalar")?;
                            (self.invocant.as_deref() == Some(self.text(of).trim())).then(|| self.key(field(i, "key")?)).flatten()
                        });
                        self.site(name, class, "method", dynamic, m);
                        let constructed = invocant.filter(|_| dynamic && qualified.is_none()).and_then(|i| match i.kind() {
                            "method_call_expression" | "ambiguous_function_call_expression" => construction(i, self.source),
                            "parenthesized_expression" => named(i).into_iter().next().and_then(|i| construction(i, self.source)),
                            // `map { $_->m } (C->new, …)`
                            "scalar" if self.text(i).trim() == "$_" => self.topic(node),
                            "scalar" => {
                                let name = self.text(i).trim().to_owned();
                                self.built.get(&name).or_else(|| self.file_built.get(&name)).cloned().flatten()
                            }
                            _ => None,
                        });
                        // `my $x = $self->{key}; $x->m`
                        let (constructed, self_field) = match constructed {
                            Some((of, key)) if of.starts_with("{}") => (None, (self.invocant.as_deref() == of.get(2..)).then_some(key)),
                            other => (other, self_field),
                        };
                        if let Some(site) = self.model.sites.last_mut() {
                            site.constructed = constructed.map(|(class, sub)| (normalize_package(&class), sub));
                            site.self_field = self_field;
                        }
                        if own {
                            if let Some(site) = self.model.sites.last_mut() {
                                site.self_invocant = true;
                            }
                        }
                    }
                }
                for child in named(node) {
                    if Some(child) != field(node, "method") && Some(child) != invocant.filter(|i| i.kind() == "bareword") {
                        self.walk(child);
                    }
                }
                return;
            }
            // an assignment to a named typeglob rebinds the sub of that name
            "assignment_expression" => {
                self.note_field(node);
                let mut left = field(node, "left");
                if let Some(l) = left.filter(|l| l.kind() == "localization_expression") {
                    left = named(l).into_iter().next();
                }
                if let Some(glob) = left.filter(|g| g.kind() == "glob") {
                    if let Some(name) = named(glob).into_iter().next() {
                        let text = match name.kind() {
                            "varname" if named(name).is_empty() => Some(self.text(name)),
                            // `*{"Pkg::name"}` with a constant string
                            "glob_deref_expression" => {
                                let t = self.text(name);
                                let inner = t.trim().trim_start_matches('{').trim_end_matches('}').trim().to_owned();
                                ((inner.starts_with('"') && inner.ends_with('"')) || (inner.starts_with('\'') && inner.ends_with('\'')))
                                    .then(|| inner[1..inner.len() - 1].to_owned())
                                    .filter(|n| !n.contains('$') && !n.contains('@') && !n.is_empty())
                            }
                            _ => None,
                        };
                        if let Some(text) = text {
                            let (package, base) = split_qualified(&text);
                            let qualified = format!("{}::{}", package.unwrap_or_else(|| self.package.clone()), base);
                            if !self.model.rebound.contains(&qualified) {
                                self.model.rebound.push(qualified);
                            }
                        }
                    }
                }
            }
            // a builtin's name alone (`my @r = glob;`): a call when a sub overrides it (call() decides)
            "function" => {
                self.call(node, "call");
                return;
            }
            // a bareword term that calls a sub
            "bareword" => {
                self.bareword(node);
                return;
            }
            // (the body of a heredoc has children only for its interpolations, `@{[ f() ]}` that perl compiles)
            "comment" | "pod" => return,
            _ => {}
        }
        self.walk_children(node);
    }

    /// the indirect object syntax `METHOD CLASS ARGS` (`new Foo::Bar(1)`, `import Test::NoWarnings`): perl
    /// (toke.c S_intuit_method) reads a method call when the first word is not a sub it knows and the second is not
    /// a sub; statically: the first word is not a sub of this file, and the second has the form of a class name (its
    /// last segment capitalized, not all capitals: `Foo::bar()`, `MY::CONST` stay calls).
    fn indirect_method(&mut self, node: Node) -> bool {
        if node.kind() != "ambiguous_function_call_expression" {
            return false;
        }
        // `autoflush STDOUT 1` (the grammar's indirect object filehandle): a method of the handle's IO object
        // for any word that is not a builtin taking a filehandle (`print STDERR …`)
        if let (Some(f), Some(io)) = (field(node, "function"), named(node).into_iter().find(|n| n.kind() == "indirect_object")) {
            let method = self.text(f);
            let handle = self.text(io);
            if KEYWORDS.contains(&method.as_str()) || method.contains("::") || method.starts_with('&')
                || !handle.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                return false;
            }
            self.site(method, Some(handle), "method", false, f);
            if let Some(args) = field(node, "arguments") {
                self.walk(args);
            }
            return true;
        }
        let (Some(f), Some(args)) = (field(node, "function"), field(node, "arguments")) else {
            return false;
        };
        let method = self.text(f);
        // (a feature keyword, `method` of the class feature, is a plain word without its feature; a method name
        // with a capital is read only before a qualified class, `Tgetent Term::Cap { … }`)
        let class_text = match args.kind() {
            "list_expression" => named(args).into_iter().next().map(|a| self.text(a)).unwrap_or_default(),
            _ => self.text(args),
        };
        let qualified_class = class_text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).next().is_some_and(|w| w.contains("::"));
        if method.contains("::") || method.starts_with('&')
            || !(method.starts_with(|c: char| c.is_ascii_lowercase()) || (qualified_class && method.starts_with(|c: char| c.is_ascii_uppercase())))
            || (KEYWORDS.contains(&method.as_str()) && !FEATURE_KEYWORDS.contains(&method.as_str())) {
            return false;
        }
        // (`is(method Pack ('a'), 'x')`: the class is the first element of the list that follows the method name)
        let (args, more) = match args.kind() {
            "list_expression" => match named(args).into_iter().next() {
                Some(first) => (first, Some(args)),
                None => return false,
            },
            _ => (args, None),
        };
        let (class_node, rest) = match args.kind() {
            "bareword" | "function" => (args, None),
            "function_call_expression" | "ambiguous_function_call_expression" => match field(args, "function") {
                Some(c) => (c, Some(args)),
                None => return false,
            },
            _ => return false,
        };
        let class = self.text(class_node);
        // (a builtin is no class: `ok open($fh, …)` calls ok with what open returns, toke.c `!keyword(…)`)
        if KEYWORDS.contains(&class.as_str()) {
            return false;
        }
        // (nor a sub perl knows, toke.c `indirgv && GvCVu(indirgv)`: `diag Dumper($x)` after
        // `use Data::Dumper`, `ok Internals::SvREADONLY($x)`, a function of a namespace of perl's core)
        let (class_package, class_base) = split_qualified(&class);
        if class_package.as_deref().is_some_and(|p| CORE_FUNCTION_PACKAGES.contains(&p))
            || (class_package.is_none() && (self.known(&class_base, line(f))
                || self.package_subs.contains(&(self.package.clone(), class_base.clone())))) {
            return false;
        }
        let last = class.rsplit("::").next().unwrap_or("");
        let mut chars = last.chars();
        // (a standard filehandle makes it a method too, `autoflush STDOUT 1`: toke.c GvIO of the word)
        let handle = matches!(class.as_str(), "STDIN" | "STDOUT" | "STDERR");
        let classlike = (chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.any(|c| c.is_ascii_lowercase()))
            || self.barewords.packages.contains(&normalize_package(&class)) // `bootstrap DBI` (a loaded package)
            || handle;
        if !classlike || class.starts_with('&') {
            return false;
        }
        // a sub of the file named like the method: still a method call when perl knows the class (toke.c: `!cv ||
        // gv_stashpvn(class)`), i.e. the file loads or declares it
        // (a qualified class, `new DBIx::Class::Storage::Statistics()`, is loaded by the code that uses it:
        // otherwise perl would call the file's `new` with the result of an undefined `DBIx::Class::Storage::Statistics()`)
        // (also a sub perl knows by import, `is HvENAME($h)` after `use Test::More`)
        let known_sub = self.package_subs.contains(&(self.package.clone(), method.clone()))
            || self.imported(&method, line(f));
        if known_sub && !self.barewords.packages.contains(&normalize_package(&class)) && !class.contains("::") && !handle {
            return false;
        }
        self.site(method, Some(normalize_package(&class)), "method", false, f);
        if let Some(call) = rest {
            for child in named(call) {
                if Some(child) != field(call, "function") {
                    self.walk(child);
                }
            }
        }
        if let Some(list) = more {
            for child in named(list).into_iter().skip(1) {
                self.walk(child);
            }
        }
        true
    }

    /// a `bareword` term (see BarewordContext); filehandles, class names (`Foo::`), handles and constants are
    /// not calls.
    fn bareword(&mut self, node: Node) {
        let text = self.text(node);
        // `use_ok Time::gmtime;` / `require_ok Foo`: the module name
        if node.parent().is_some_and(|p| matches!(p.kind(), "function_call_expression" | "ambiguous_function_call_expression")
            && field(p, "function").is_some_and(|f| matches!(self.text(f).as_str(), "use_ok" | "require_ok"))) {
            return;
        }
        // `v10`, `v1` are v-string literals (toke.c: `v` and digits), not barewords
        if text.len() > 1 && text.starts_with('v') && text[1..].chars().all(|c| c.is_ascii_digit()) {
            return;
        }
        // the class of `$x isa B::CV` is a name, not a call
        if node.parent().is_some_and(|p| p.kind() == "relational_expression" && field(p, "right") == Some(node)
            && field(p, "operator").map(|o| self.text(o)).as_deref() == Some("isa")) {
            return;
        }
        if text.ends_with("::") || text.contains('\'') || KEYWORDS.contains(&text.as_str())
            || matches!(text.as_str(), "STDIN" | "STDOUT" | "STDERR" | "ARGV" | "ARGVOUT" | "DATA" | "ENV" | "INC" | "SIG")
            || self.barewords.constants.contains(&text) || self.filehandle_slot(node) {
            return;
        }
        let at = line(node);
        let (package, base) = split_qualified(&text);
        // a bareword naming a package is a class name, also under strict (`bless({}, RT72740b)`,
        // `use if COND, File::Spec::Functions, …`): strict accepts it because the package exists
        let mut chars = base.chars();
        let classlike = chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.any(|c| c.is_ascii_lowercase())
            && !base.contains('_'); // (`Unicode::Collate::UCA_Version` is a function)
        // (a CamelCase function of a package the file loads stays a call, `Unicode::UCD::UnicodeVersion` after
        // `use Unicode::UCD`)
        let loaded_prefix = package.as_ref().is_some_and(|p| self.barewords.packages.contains(p));
        if self.barewords.packages.contains(&normalize_package(&text)) || (package.is_some() && classlike && !loaded_prefix) {
            return;
        }
        let strict = self.barewords.strict_from.is_some_and(|l| l <= at) && !self.barewords.no_strict.iter().any(|(a, b)| *a <= at && at <= *b);
        let known = package.is_none() && self.known(&base, at);
        let tagged = package.is_none() && self.barewords.tags_from.is_some_and(|l| l <= at) && base.len() > 1
            && base.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            && base.chars().any(|c| c.is_ascii_uppercase());
        // a qualified bareword term names a sub unless it is a class name (`AE::now`, `EV::loop`: perl calls
        // the sub it knows; `AnyEvent::WIN32`, a capitals constant of a loaded package; `Foo::Bar` stays a class)
        let qualified = package.as_ref().is_some_and(|p| {
            base.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                // (a mixed-case name with `_` is a function, `Unicode::Collate::UCA_Version`; so is a
                // CamelCase name of a package the file loads, `Unicode::UCD::UnicodeVersion`)
                || (base.contains('_') && base.chars().any(|c| c.is_ascii_lowercase()))
                || (self.barewords.packages.contains(p) && base.chars().any(|c| c.is_ascii_lowercase()))
                || (self.barewords.packages.contains(p) && base.len() > 1
                    && base.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        });
        if strict || known || tagged || qualified {
            self.call(node, "call");
        }
    }

    /// a sub named `lock` exists in the file: declared, or assigned to the glob (`*lock = sub { 0 }` in
    /// Test::Builder's BEGIN without threads).
    fn weak_lock(&self, at: usize) -> bool {
        // (a glob assigned in a BEGIN block,; one assigned at run time is not there yet; and only
        // from where it is defined, lib/perl5db.pl assigns `*lock` in a BEGIN block after its `lock($DBGR)`)
        self.known("lock", at)
    }

    /// `NAME (…)` heading the arguments of print/printf/say, NAME in capitals, unknown, blank before `(`.
    fn print_handle_call(&self, node: Node) -> bool {
        let Some(f) = field(node, "function") else { return false };
        let name = self.text(f);
        if !name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') || !name.starts_with(|c: char| c.is_ascii_uppercase())
            || self.known(&name, line(f)) || !self.source.get(f.end_byte()).is_some_and(|b| b.is_ascii_whitespace()) {
            return false;
        }
        let mut child = node;
        while let Some(parent) = child.parent() {
            if parent.start_byte() != child.start_byte() && field(parent, "arguments") != Some(child) {
                return false;
            }
            if matches!(parent.kind(), "function_call_expression" | "ambiguous_function_call_expression")
                && field(parent, "arguments") == Some(child) {
                return field(parent, "function").is_some_and(|p| matches!(self.text(p).as_str(), "print" | "printf" | "say"));
            }
            child = parent;
        }
        false
    }

    /// the only expression of a `${ … }` / `@{ … }` block is `NAME{…}` or `NAME[…]` with the subscript right
    /// after the name.
    fn braced_element(&self, node: Node) -> bool {
        let (Some(f), Some(args)) = (field(node, "function"), field(node, "arguments")) else { return false };
        if !matches!(args.kind(), "anonymous_hash_expression" | "anonymous_array_expression") || f.end_byte() != args.start_byte()
            || self.text(f).starts_with('&') {
            return false;
        }
        let statement = node.parent().filter(|p| p.kind() == "expression_statement");
        let block = statement.and_then(|s| s.parent()).filter(|b| b.kind() == "block" && named(*b).len() == 1);
        block.and_then(|b| b.parent()).is_some_and(|v| v.kind() == "varname")
    }

    /// whether the feature keyword `name` (fc, evalbytes) is on at line `at`.
    fn feature_on(&self, name: &str, at: usize) -> bool {
        // (the innermost, i.e. latest, `use`/`no feature` whose block contains the line decides)
        self.barewords.feature_events.iter().filter(|(k, a, b, _)| k == name && *a <= at && at <= *b)
            .max_by_key(|(_, a, _, _)| *a).is_some_and(|(_, _, _, on)| *on)
    }

    /// whether perl knows the sub `name` at line `at` in the current package (declared in the file, or
    /// imported into this package).
    fn known(&self, name: &str, at: usize) -> bool {
        self.barewords.known.get(name).is_some_and(|v| v.iter().any(|(l, p)| *l <= at && p.as_deref().is_none_or(|p| p == self.package)))
    }

    /// whether a sub `name` is imported into the current package at line `at`.
    fn imported(&self, name: &str, at: usize) -> bool {
        self.barewords.imported.get(name).is_some_and(|v| v.iter().any(|(l, p)| *l <= at && p.as_deref().is_none_or(|p| p == self.package)))
    }

    /// whether `use autodie` / `use Fatal` replaces the builtin `name` at `at`.
    fn autodie(&self, name: &str, at: usize) -> bool {
        self.barewords.autodie.iter().any(|(from, to, names)| *from <= at && at <= *to && names.contains(name))
    }

    /// the builtin of a func0op/func1op node when a sub overrides it: (name, Some("CORE::GLOBAL")) for
    /// `*CORE::GLOBAL::NAME`, (name, None) for an imported sub.
    fn overridden_builtin(&self, node: Node) -> Option<(String, Option<String>)> {
        let op = node.child(0)?;
        let name = self.text(op);
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || NON_OVERRIDABLE.contains(&name.as_str()) {
            return None;
        }
        if self.barewords.core_global.get(&name).is_some_and(|l| *l <= line(node))
            && !self.imported(&name, line(node)) {
            return Some((name, Some("CORE::GLOBAL".to_owned())));
        }
        if name == "lock" && self.weak_lock(line(node)) {
            return Some((name, None)); // the weak keyword `lock`
        }
        // `fc`/`evalbytes` without their feature are names of subs
        if matches!(name.as_str(), "fc" | "evalbytes") && !self.feature_on(&name, line(node)) {
            return Some((name, None));
        }
        if self.autodie(&name, line(node)) {
            return Some((name, None));
        }
        self.imported(&name, line(node)).then_some((name, None))
    }

    /// whether the branch of an `if`/`unless`/`elsif` (or a postfix `if`/`unless`) with a literal condition
    /// runs: a number (0 is false) or a string without interpolation ('' and '0' are false); None otherwise.
    fn literal_condition(&self, node: Node) -> Option<bool> {
        let condition = field(node, "condition")?;
        let truth = self.literal_truth(condition)?;
        // `unless` (the first token of the statement or of the postfix modifier) inverts
        let unless = if node.kind() == "postfix_conditional_expression" {
            named(node).first().and_then(|e| e.next_sibling()).is_some_and(|k| self.text(k) == "unless")
        } else {
            node.child(0).is_some_and(|k| self.text(k) == "unless")
        };
        Some(truth != unless)
    }

    /// the value of a constant expression perl folds: a number, a string without interpolation, `ord` of one
    /// (`ord "A" == 65`: the ASCII test of core modules), a comparison of two such values; `&&`/`||`/`!`;
    /// integers exactly (`~0 - 1 == (~0) - 2` is false on 64-bit perl), `+ - *`, simple escapes (`"\t" eq "\011"`).
    fn constant_value(&self, node: Node) -> Option<ConstValue> {
        let truthy = |v: &ConstValue| match v {
            ConstValue::Int(n) => *n != 0,
            ConstValue::Num(n) => *n != 0.0,
            ConstValue::Str(s) => !(s.is_empty() || s == "0"),
        };
        match node.kind() {
            "number" => {
                let t = self.text(node).replace('_', "").to_ascii_lowercase();
                if let Some(h) = t.strip_prefix("0x") {
                    return i128::from_str_radix(h, 16).ok().map(ConstValue::Int);
                }
                if let Some(b) = t.strip_prefix("0b") {
                    return i128::from_str_radix(b, 2).ok().map(ConstValue::Int);
                }
                if t.len() > 1 && t.starts_with('0') && t.chars().all(|c| c.is_ascii_digit()) {
                    return i128::from_str_radix(&t[1..], 8).ok().map(ConstValue::Int);
                }
                if t.chars().all(|c| c.is_ascii_digit()) {
                    return t.parse::<i128>().ok().map(ConstValue::Int);
                }
                t.parse::<f64>().ok().map(ConstValue::Num)
            }
            "string_literal" | "interpolated_string_literal" => {
                let t = self.text(node);
                let inner = t.get(1..t.len().saturating_sub(1))?;
                if node.kind() == "string_literal" {
                    return Some(ConstValue::Str(inner.replace("\\\\", "\\").replace("\\'", "'")));
                }
                if inner.contains(['$', '@']) {
                    return None;
                }
                unescape(inner).map(ConstValue::Str)
            }
            "parenthesized_expression" => named(node).into_iter().next().and_then(|n| self.constant_value(n)),
            "func1op_call_expression" | "function_call_expression" => {
                let t = self.text(node);
                let name: String = t.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
                let arg = named(node).into_iter().filter(|n| n.kind() != "function").last()?;
                match (name.as_str(), self.constant_value(arg)?) {
                    ("ord", ConstValue::Str(s)) => Some(ConstValue::Int(s.chars().next().map_or(0, |c| c as i128))),
                    // (`int(1.234) == 1`, t/op/int.t)
                    ("int", ConstValue::Int(n)) => Some(ConstValue::Int(n)),
                    ("int", ConstValue::Num(n)) if n.is_finite() => Some(ConstValue::Int(n.trunc() as i128)),
                    ("abs", ConstValue::Int(n)) => Some(ConstValue::Int(n.abs())),
                    ("abs", ConstValue::Num(n)) => Some(ConstValue::Num(n.abs())),
                    _ => None,
                }
            }
            "unary_expression" => {
                let op = self.text(field(node, "operator")?);
                let v = self.constant_value(field(node, "operand")?)?;
                match (op.as_str(), v) {
                    ("!" | "not", v) => Some(ConstValue::Int(if truthy(&v) { 0 } else { 1 })),
                    ("~", ConstValue::Int(n)) if n >= 0 && n <= u64::MAX as i128 => Some(ConstValue::Int(!(n as u64) as i128)),
                    ("-", ConstValue::Int(n)) => Some(ConstValue::Int(-n)),
                    ("-", ConstValue::Num(n)) => Some(ConstValue::Num(-n)),
                    _ => None,
                }
            }
            "binary_expression" | "lowprec_logical_expression" => {
                let op = self.text(field(node, "operator")?);
                let left = self.constant_value(field(node, "left")?)?;
                match op.as_str() {
                    "&&" | "and" if !truthy(&left) => Some(left),
                    "||" | "or" if truthy(&left) => Some(left),
                    "&&" | "and" | "||" | "or" => self.constant_value(field(node, "right")?),
                    "+" | "-" | "*" => {
                        let right = self.constant_value(field(node, "right")?)?;
                        match (left, right) {
                            (ConstValue::Int(a), ConstValue::Int(b)) => Some(ConstValue::Int(match op.as_str() {
                                "+" => a.checked_add(b)?,
                                "-" => a.checked_sub(b)?,
                                _ => a.checked_mul(b)?,
                            })),
                            (a, b) => {
                                let (a, b) = (const_num(&a)?, const_num(&b)?);
                                Some(ConstValue::Num(match op.as_str() { "+" => a + b, "-" => a - b, _ => a * b }))
                            }
                        }
                    }
                    _ => None,
                }
            }
            "equality_expression" | "relational_expression" => {
                let (l, r) = (self.constant_value(field(node, "left")?)?, self.constant_value(field(node, "right")?)?);
                let op = self.text(field(node, "operator")?);
                let text = |v: &ConstValue| match v {
                    ConstValue::Int(n) => n.to_string(),
                    ConstValue::Num(n) => n.to_string(),
                    ConstValue::Str(s) => s.clone(),
                };
                let ordering = || match (&l, &r) {
                    (ConstValue::Int(a), ConstValue::Int(b)) => Some(a.cmp(b)),
                    _ => const_num(&l)?.partial_cmp(&const_num(&r)?),
                };
                let truth = match op.as_str() {
                    "==" => ordering()? == std::cmp::Ordering::Equal,
                    "!=" => ordering()? != std::cmp::Ordering::Equal,
                    "<" => ordering()? == std::cmp::Ordering::Less,
                    ">" => ordering()? == std::cmp::Ordering::Greater,
                    "<=" => ordering()? != std::cmp::Ordering::Greater,
                    ">=" => ordering()? != std::cmp::Ordering::Less,
                    "eq" => text(&l) == text(&r),
                    "ne" => text(&l) != text(&r),
                    _ => return None,
                };
                Some(ConstValue::Int(i128::from(truth)))
            }
            _ => None,
        }
    }

    /// the truth of a literal: a number (0 is false) or a string without interpolation ('' and '0' are false).
    fn literal_truth(&self, condition: Node) -> Option<bool> {
        if matches!(condition.kind(), "equality_expression" | "relational_expression" | "parenthesized_expression"
            | "binary_expression" | "lowprec_logical_expression" | "unary_expression") {
            return match self.constant_value(condition)? {
                ConstValue::Int(n) => Some(n != 0),
                ConstValue::Num(n) => Some(n != 0.0),
                ConstValue::Str(s) => Some(!(s.is_empty() || s == "0")),
            };
        }
        let truth = match condition.kind() {
            "number" => {
                let t = self.text(condition).replace('_', "").to_ascii_lowercase();
                let zero = if let Some(h) = t.strip_prefix("0x") {
                    u64::from_str_radix(h, 16).ok()? == 0
                } else if let Some(b) = t.strip_prefix("0b") {
                    u64::from_str_radix(b, 2).ok()? == 0
                } else {
                    t.parse::<f64>().ok()? == 0.0
                };
                !zero
            }
            "string_literal" => {
                let t = self.text(condition);
                let inner = t.get(1..t.len().saturating_sub(1)).unwrap_or("");
                !(inner.is_empty() || inner == "0")
            }
            _ => return None,
        };
        Some(truth)
    }

    /// the bareword is a filehandle or dirhandle argument of an I/O builtin.
    fn filehandle_slot(&self, node: Node) -> bool {
        let Some(parent) = node.parent() else { return false };
        // a qualified function name after a filetest is no filehandle (`-f CPAN::find_perl ? …`; `open foo::bar,
        // …` and `select foo::bar` keep a qualified handle)
        let text = self.text(node);
        let filetest = parent.kind() == "func1op_call_expression" && self.text(parent).starts_with('-');
        if filetest && text.contains("::") && text.rsplit("::").next().is_some_and(|b| b.starts_with(|c: char| c.is_ascii_lowercase())) {
            return false;
        }
        // the only argument of print/printf/say is the filehandle (`{ print F }`, `print OPTBLD;`: $_ to F);
        // not a qualified function name, `print version::new`
        let function_like = text.contains("::") && text.rsplit("::").next().is_some_and(|b| b.starts_with(|c: char| c.is_ascii_lowercase()));
        if !function_like && matches!(parent.kind(), "function_call_expression" | "ambiguous_function_call_expression")
            && field(parent, "function").is_some_and(|f| matches!(self.text(f).as_str(), "print" | "printf" | "say"))
            && field(parent, "arguments") == Some(node) {
            return true;
        }
        let builtin_of = |call: Node| -> Option<String> {
            match call.kind() {
                "func1op_call_expression" => Some(self.text(call).split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).next().unwrap_or("").to_owned()),
                _ => field(call, "function").map(|f| self.text(f)),
            }
        };
        let first_args = |call: Node| -> usize {
            match builtin_of(call) {
                Some(name) if name.starts_with('-') && name.len() == 2 => 1, // filetests: -e FH
                Some(name) if TWO_HANDLE_BUILTINS.contains(&name.as_str()) => 2,
                Some(name) if FILEHANDLE_BUILTINS.contains(&name.as_str()) => 1,
                _ => 0,
            }
        };
        match parent.kind() {
            "func1op_call_expression" | "function_call_expression" | "ambiguous_function_call_expression" | "func0op_call_expression" => first_args(parent) > 0,
            "list_expression" => match parent.parent() {
                Some(call) => {
                    let slots = first_args(call);
                    slots > 0 && named(parent).into_iter().take(slots).any(|n| n == node)
                }
                None => false,
            },
            "indirect_object" | "require_expression" | "use_statement" | "format_statement" => true,
            _ => false,
        }
    }

    fn walk_children(&mut self, node: Node) {
        for child in named(node) {
            self.walk(child);
        }
    }

    /// the names of `has NAME`, `has 'NAME'`, `has [qw(a b)]`, `has(NAME => …)`.
    fn accessors(&mut self, call: Node) {
        let Some(mut first) = field(call, "arguments") else { return };
        loop {
            match first.kind() {
                "list_expression" | "parenthesized_expression" => match named(first).into_iter().next() {
                    Some(n) => first = n,
                    None => return,
                },
                _ => break,
            }
        }
        let names: Vec<String> = match first.kind() {
            "autoquoted_bareword" | "bareword" => vec![self.text(first)],
            "string_literal" | "interpolated_string_literal" | "quoted_word_list" => import_symbols(first.kind(), &self.text(first)),
            "anonymous_array_expression" => list_words(first, self.source, None),
            _ => Vec::new(),
        };
        let signature = self.text(call).lines().next().unwrap_or("").trim().to_owned();
        for name in names.into_iter().filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_') && !n.starts_with(|c: char| c.is_ascii_digit())) {
            self.model.generated.push(Generated {
                name,
                package: self.package.clone(),
                kind: "accessor",
                line_start: line(call),
                line_end: end_line(call),
                signature: signature.clone(),
            });
        }
    }
}

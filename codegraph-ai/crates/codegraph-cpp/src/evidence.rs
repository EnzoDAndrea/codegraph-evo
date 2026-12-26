// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! source-local AST evidence, never basename guesses.
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

mod receiver_expr;

#[derive(Default)]
pub(crate) struct Evidence {
    pub functions: Vec<FunctionEvidence>,
    pub classes: Vec<(usize, usize)>,
    /// per class (as `classes`), its innermost preprocessor branch and every branch key
    /// around it
    pub class_branches: Vec<ClassBranch>,
    /// per class (as `classes`), the line of its `Q_OBJECT` or `Q_GADGET` macro
    pub qt_meta: Vec<Option<usize>>,
    pub syntax_partial: bool,
    pub structures: Vec<MacroDeclaration>,
    /// the constructions, as call sites
    pub constructions: Vec<serde_json::Value>,
    pub calls: Vec<CallEvidence>,
    /// how many operands that are not run are around what is being read
    pub unevaluated: u32,
    pub macros: HashSet<String>,
    pub declarations: HashSet<String>,
    pub namespaces: HashSet<String>,
    /// the scope of every `using` directive/declaration and namespace alias
    pub usings: Vec<UsingScope>,
    /// the name each entry of `usings` introduces (`*`: any name, a directive or an unread
    /// declaration)
    pub using_names: Vec<String>,
    /// for each entry of `usings`, the namespace a namespace-scope using-directive nominates as
    /// written (`detail`, `eva::test`, `::eva`); None for any other using
    pub using_nominated: Vec<Option<String>>,
    /// for each entry of `usings`, a namespace-scope using-declaration whose declared
    /// name is recorded in `using_declarations`
    pub using_declared: Vec<bool>,
    /// the namespace-scope using-directives of the file: (enclosing namespace, nominated as
    /// written, line)
    pub using_directives: Vec<(String, String, usize)>,
    /// the namespace-scope using-declarations of the file: (enclosing namespace, the
    /// declared name as written, `a::f` or `::a::f`, line)
    pub using_declarations: Vec<(String, String, usize)>,
    /// what each of `usings` names, as written (`a::b` of `using namespace a::b;`, `a::f` of
    /// `using a::f;`), empty when it is something else
    pub using_written: Vec<String>,
    /// the inline namespaces (`out::v2`), whose members are members of the one around them
    pub inline_namespaces: Vec<String>,
    /// `template <class T, class A = std::allocator<T>> class Table;`: the name and the parameters of the
    /// class templates declared with a default apart from their definition
    pub forward_templates: Vec<String>,
    /// `View(T&...) -> View<get_t<T...>>;`: name, parameters of the header, parameters, result (JSON)
    pub deduction_guides: Vec<String>,
    /// `TYPED_TEST_SUITE(Storage, StorageTypes);`: `Storage|StorageTypes`
    pub typed_suites: Vec<String>,
    /// the namespace-scope variables of the file: (enclosing namespace, name, written type
    /// with its pointers)
    pub namespace_variables: Vec<(String, String, String)>,
    /// the file- and namespace-scope namespace aliases: (enclosing namespace, alias, target as
    /// written, line)
    pub namespace_aliases: Vec<(String, String, String, usize)>,
    /// (namespace, name) of every file- or namespace-scope `using` (name `*`
    /// for a directive, the declared leaf for a using-declaration; namespace aliases excluded)
    pub exported_usings: Vec<(String, String, usize)>,
    /// the line of every `#include`, in the order of the IR's imports
    pub include_lines: Vec<usize>,
    /// the start byte of every `#include`, in the same order
    pub include_starts: Vec<usize>,
    /// the lexical namespace each `#include` is written in (`""` outside any)
    pub include_namespaces: Vec<String>,
    /// the macro forms blanked in class bodies before the final parse
    pub class_macros: Vec<crate::macro_scope::BlankedMacro>,
    /// the macros the file defines, by kind
    pub macro_definitions: crate::macro_scope::MacroDefinitions,
    /// type aliases and namespace-scope prototypes, mapped after the in-file resolution
    pub symbol_declarations: Vec<crate::declarations::Declaration>,
    /// every `#define` of the original source, mapped as a declaration of the file
    pub macro_symbols: Vec<crate::macro_scope::MacroSymbol>,
    pub macro_alternatives: HashSet<String>,
    /// the identifiers alone on their line where an object-like macro may open or
    /// close braces, from the original source
    pub macro_sites: Vec<crate::macro_scope::MacroSite>,
    pub macro_uses: Vec<crate::macro_expansion::MacroUse>,
    /// per class (as `classes`), what its own scope declares for the unqualified
    /// lookup of its out-of-class member definitions (None for an enum or a class without body)
    pub class_lookups: Vec<Option<ClassLookup>>,
}
/// the names a class body declares
/// (as: members, nested types, enumerators of unscoped enums, aliases, its own injected name), why they may be
/// incomplete, and the number of bases written in its base clause.
#[derive(Debug, Clone)]
pub(crate) struct ClassLookup {
    pub members: Vec<String>,
    pub unproven: Option<&'static str>,
    pub bases: usize,
    /// `name|ptr|D` / `name|val|D` for every data member declared `D`, `D*`, `D&`,
    /// `const D*`, `std::unique_ptr<D>` or `std::shared_ptr<D>` (`ptr`: called through `->`, `val`: through `.`)
    pub fields: Vec<String>,
    pub field_cv: Vec<String>,
    /// the type parameters of a class template (see [`template_types`])
    pub template_types: Option<Vec<String>>,
    /// CPP-08: see [`template_names`]
    pub template_names: Option<Vec<String>>,
    /// the members of bases the class names by `using B::f;`
    pub usings: Vec<String>,
    /// the parameters of the class template (see [`template_parameters_written`])
    pub parameters: Vec<String>,
    /// the members of bases its using-declarations name, as written (`Reader::open`, `Fs::operator()...`)
    pub using_paths: Vec<String>,
    /// the bases as written, arguments and `...` included
    /// see [`header_requires`]
    pub asks: Vec<String>,
    pub written_bases: Vec<String>,
    /// see [`conditions`]
    pub conditions: String,
    /// every member the body declares is known (its using-declarations aside)
    pub members_known: bool,
}
/// where a `using` directive, using-declaration or namespace alias blocks the
/// unqualified lookup of `cpp_local_v1` (`using_lookup`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum UsingScope {
    /// the sites starting in `[start, end)`: the rest of a block, or a whole class body
    Range(usize, usize),
    /// the sites starting after the byte whose lexical or lookup namespace is this one or nested in it (`""`: every
    /// site, file scope)
    Namespace(usize, String),
    /// an undeterminable scope: the whole file
    File,
}
/// the names of the named namespaces around `n`, outermost first (`a::b`); anonymous
/// namespaces add nothing, inline ones their name (as the qualified names of the definitions).
fn lexical_namespace(n: Node, source: &[u8]) -> String {
    let mut names = Vec::new();
    let mut parent = n.parent();
    while let Some(p) = parent {
        if p.kind() == "namespace_definition" {
            if let Some(name) = p.child_by_field_name("name") {
                names.push(text(name, source));
            }
        }
        parent = p.parent();
    }
    names.reverse();
    names.join("::")
}
/// the scope of a `using` directive/declaration or namespace alias `n`.
/// statement labels, `case`/`default` and attributes belong to the enclosing block;
/// the body of a constructor with alternative headers (`conditional_constructor_body`) is a block; an unbraced labeled
/// substatement of a control statement is its own block scope ([stmt.pre]); only an `ERROR` ancestor (or a node the
/// grammar never puts there) keeps the whole file.
fn using_scope(n: Node, source: &[u8]) -> UsingScope {
    let scope = using_scope_in_tree(n, source);
    // in a file with parse errors the recovery may lift a using out of its namespace (a lost
    // `}` earlier): the namespaces written around it in the text decide, when the text balances
    let mut root = n;
    while let Some(p) = root.parent() {
        root = p;
    }
    if !root.has_error() || matches!(scope, UsingScope::Range(..)) {
        return scope;
    }
    let tree_namespace = match &scope {
        UsingScope::Namespace(_, namespace) => namespace.clone(),
        _ => String::new(),
    };
    match textual_namespace(source, n.start_byte()) {
        Some(Some(namespace)) if namespace != tree_namespace => {
            if namespace.is_empty() { UsingScope::File } else { UsingScope::Namespace(n.start_byte(), namespace) }
        }
        // inside a class or function body in the text: never a namespace-scope using
        Some(None) => UsingScope::Range(n.start_byte(), source.len()),
        _ => scope,
    }
}

/// the namespace written around `at` (`a::b`, empty for the file scope; anonymous and inline
/// namespaces and `extern "C"` blocks are transparent), from the braces of the text with comments, literals and
/// preprocessor lines left out. `Some(None)`: `at` is inside another brace (class, function, initializer). `None`: the
/// braces of the whole text do not balance (conditional branches), no answer.
fn textual_namespace(source: &[u8], at: usize) -> Option<Option<String>> {
    // each open brace: Some(name) for a namespace (empty for a transparent one), None for any other
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut answer: Option<Option<String>> = None;
    let mut statement_start = 0usize;
    let mut i = 0usize;
    let mut line_start = true;
    while i < source.len() {
        if i >= at && answer.is_none() {
            answer = Some(if stack.iter().all(Option::is_some) {
                Some(stack.iter().flatten().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("::"))
            } else {
                None
            });
        }
        let b = source[i];
        match b {
            b'\n' => {
                line_start = true;
                i += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' => {
                i += 1;
                continue;
            }
            b'#' if line_start => {
                // a preprocessor line and its continuations
                while i < source.len() && source[i] != b'\n' {
                    if source[i] == b'\\' && source.get(i + 1) == Some(&b'\n') {
                        i += 1;
                    }
                    i += 1;
                }
                statement_start = i;
                continue;
            }
            b'/' if source.get(i + 1) == Some(&b'/') => {
                while i < source.len() && source[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if source.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < source.len() && !(source[i] == b'*' && source[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
                line_start = false;
                continue;
            }
            b'"' | b'\'' => {
                // a raw string `R"d(…)d"`
                if b == b'"' && i > 0 && source[i - 1] == b'R' {
                    let open = source[i + 1..].iter().position(|c| *c == b'(')?;
                    let delimiter = [b")".as_slice(), &source[i + 1..i + 1 + open], b"\"".as_slice()].concat();
                    let end = source[i..].windows(delimiter.len()).position(|w| w == delimiter.as_slice())?;
                    i += end + delimiter.len();
                    line_start = false;
                    continue;
                }
                // a digit separator (`1'000`) is no literal
                if b == b'\'' && i > 0 && source[i - 1].is_ascii_alphanumeric() && source.get(i + 1).is_some_and(u8::is_ascii_alphanumeric) {
                    i += 1;
                    continue;
                }
                i += 1;
                while i < source.len() && source[i] != b && source[i] != b'\n' {
                    if source[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
                line_start = false;
                continue;
            }
            b'{' => {
                let head = String::from_utf8_lossy(&source[statement_start..i]);
                let words: Vec<&str> = head.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':' || c == '"')).filter(|w| !w.is_empty()).collect();
                let entry = match words.iter().rposition(|w| *w == "namespace") {
                    Some(k) if words[k + 1..].iter().all(|w| !w.contains('"')) && words.len() - k <= 2 => {
                        let inline = k > 0 && words[k - 1] == "inline";
                        Some(if inline { String::new() } else { words.get(k + 1).map(|w| w.to_string()).unwrap_or_default() })
                    }
                    _ if words.len() == 2 && words[0] == "extern" && words[1].starts_with('"') => Some(String::new()),
                    _ => None,
                };
                stack.push(entry);
                statement_start = i + 1;
            }
            b'}' => {
                stack.pop()?;
                statement_start = i + 1;
            }
            b';' => statement_start = i + 1,
            _ => {}
        }
        line_start = false;
        i += 1;
    }
    if !stack.is_empty() {
        return None;
    }
    answer.or(Some(Some(String::new())))
}

fn using_scope_in_tree(n: Node, source: &[u8]) -> UsingScope {
    let mut child = n;
    let mut parent = n.parent();
    while let Some(p) = parent {
        match p.kind() {
            "compound_statement" | "conditional_constructor_body" => {
                return UsingScope::Range(n.start_byte(), p.end_byte())
            }
            "field_declaration_list" => return UsingScope::Range(p.start_byte(), p.end_byte()),
            "translation_unit" => return UsingScope::Namespace(n.start_byte(), String::new()),
            "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" | "preproc_elifdef"
            | "linkage_specification" | "labeled_statement" | "case_statement" | "attributed_statement" => {}
            "if_statement" | "else_clause" | "while_statement" | "for_statement" | "for_range_loop" | "do_statement"
            | "switch_statement"
                if matches!(child.kind(), "labeled_statement" | "attributed_statement") =>
            {
                return UsingScope::Range(n.start_byte(), child.end_byte())
            }
            "declaration_list" => match p.parent() {
                Some(ns) if ns.kind() == "namespace_definition" => {
                    let inline = {
                        let mut c = ns.walk();
                        let found = ns.children(&mut c).any(|x| x.kind() == "inline");
                        found
                    };
                    // an anonymous or inline namespace: as written in the enclosing one ([namespace.udir]/4)
                    if ns.child_by_field_name("name").is_some() && !inline {
                        return UsingScope::Namespace(n.start_byte(), lexical_namespace(p, source));
                    }
                    child = ns;
                    parent = ns.parent();
                    continue;
                }
                Some(l) if l.kind() == "linkage_specification" => {}
                _ => return UsingScope::File,
            },
            _ => return UsingScope::File,
        }
        child = p;
        parent = p.parent();
    }
    UsingScope::File
}
/// `l: using X::y;` (a label before a declaration, C++23 [stmt.label]) is read by
/// the grammar as a `declaration` of type `using` (a keyword, never a type) under the `labeled_statement`.
/// A type alias `using T = …;` stays out.
fn labeled_using(n: Node, source: &[u8]) -> bool {
    n.kind() == "declaration"
        && n.parent().is_some_and(|p| p.kind() == "labeled_statement")
        && n.child(0).is_some_and(|first| first.utf8_text(source) == Ok("using"))
        && !n.utf8_text(source).unwrap_or("=").contains('=')
}
/// a label `public`/`private`/`protected` (keywords, never a statement label) is a class
/// body the grammar read as a block: the using holds in the whole block, as in a class body.
fn access_label(n: Node, source: &[u8]) -> Option<(usize, usize)> {
    let label = n.parent().filter(|p| p.kind() == "labeled_statement")?;
    let name = label.child_by_field_name("label")?.utf8_text(source).ok()?;
    if !matches!(name, "public" | "private" | "protected") {
        return None;
    }
    let mut parent = label.parent();
    while let Some(p) = parent {
        if matches!(p.kind(), "compound_statement" | "conditional_constructor_body") {
            return Some((p.start_byte(), p.end_byte()));
        }
        parent = p.parent();
    }
    None
}
/// the name a `using_declaration` introduces for the unqualified lookup: `*` for
/// a directive (or a declaration whose name cannot be read), the leaf of the declared name otherwise.
fn using_name(n: Node, source: &[u8]) -> String {
    let mut c = n.walk();
    let children: Vec<Node> = n.children(&mut c).collect();
    if children.iter().any(|x| x.kind() == "namespace") {
        return "*".to_owned();
    }
    children
        .iter()
        .rev()
        .find(|x| matches!(x.kind(), "identifier" | "qualified_identifier"))
        .and_then(|x| without_template_arguments(&text(*x, source).split_whitespace().collect::<String>()))
        .and_then(|name| name.rsplit("::").next().map(str::to_owned))
        .filter(|leaf| !leaf.is_empty() && leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .unwrap_or_else(|| "*".to_owned())
}
/// the name a using-declaration `using a::f;` declares, as written without spaces
/// (`a::f`, `::a::f`); None for a directive, `using typename`, a name with template arguments or an operator.
fn using_declared_name(n: Node, source: &[u8]) -> Option<String> {
    let mut c = n.walk();
    let children: Vec<Node> = n.children(&mut c).collect();
    if children.iter().any(|x| matches!(x.kind(), "namespace" | "typename")) {
        return None;
    }
    let written: String = children
        .iter()
        .rev()
        .find(|x| x.kind() == "qualified_identifier")?
        .utf8_text(source)
        .ok()?
        .split_whitespace()
        .collect();
    let plain = written.trim_start_matches("::");
    (plain.contains("::") && plain.split("::").all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')))
        .then_some(written)
}
/// the namespace `using namespace N;` nominates, as written without spaces (`a::b`, `::a`).
/// `namespace a = b::c;` -> (`a`, `b::c`), the target as written (`::b` kept absolute).
fn alias_definition(n: Node, source: &[u8]) -> Option<(String, String)> {
    let alias = text(n.child_by_field_name("name")?, source);
    let whole = n.utf8_text(source).ok()?;
    let (_, rest) = whole.split_once('=')?;
    let written: String = rest.trim_end().trim_end_matches(';').split_whitespace().collect();
    let plain = written.trim_start_matches("::");
    let valid = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (valid(&alias) && plain.split("::").all(valid)).then_some((alias, written))
}
fn nominated_namespace(n: Node, source: &[u8]) -> Option<String> {
    let mut c = n.walk();
    let children: Vec<Node> = n.children(&mut c).collect();
    if !children.iter().any(|x| x.kind() == "namespace") {
        return None;
    }
    let written: String = children
        .iter()
        .rev()
        .find(|x| matches!(x.kind(), "identifier" | "qualified_identifier" | "namespace_identifier"))?
        .utf8_text(source)
        .ok()?
        .split_whitespace()
        .collect();
    let plain = written.trim_start_matches("::");
    (!plain.is_empty() && plain.split("::").all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')))
        .then_some(written)
}
/// The namespace or name a using-directive or using-declaration names, as written.
fn using_text(n: Node, source: &[u8]) -> Option<String> {
    let mut c = n.walk();
    let children: Vec<Node> = n.children(&mut c).collect();
    let name = children.iter().rev().find(|x| matches!(x.kind(), "identifier" | "qualified_identifier" | "namespace_identifier"))?;
    Some(name.utf8_text(source).ok()?.split_whitespace().collect())
}
/// `name` is `namespace` or nested in it.
fn within(name: &str, namespace: &str) -> bool {
    namespace.is_empty()
        || name == namespace
        || name.strip_prefix(namespace).is_some_and(|rest| rest.starts_with("::"))
}
/// (innermost branch: byte range and key, keys of every branch around).
pub(crate) type ClassBranch = (Option<(usize, usize, BranchKey)>, Vec<BranchKey>);
pub(crate) fn class_branch(n: Node, source: &[u8]) -> ClassBranch {
    (conditional_branch(n, source), branch_keys(n, source))
}
pub(crate) struct MacroDeclaration {
    pub name: String,
    pub parent_class: Option<String>,
    pub caller_index: Option<usize>,
    pub source_kind: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub line_start: usize,
    pub line_end: usize,
}
pub(crate) struct FunctionEvidence {
    pub start_byte: usize,
    pub end_byte: usize,
    pub source_kind: String,
    pub definition_reason: Option<&'static str>,
    /// defined under an anonymous namespace (internal linkage)
    pub anonymous_namespace: bool,
    pub body_uncertain: bool,
    /// the definition holds a parse error, wherever it is
    pub partial: bool,
    pub locals: HashSet<String>,
    /// byte range and condition chain of the innermost preprocessor branch holding the
    /// definition.
    pub branch: Option<(usize, usize, BranchKey)>,
    /// the keys of every branch around the definition
    pub branches: Vec<BranchKey>,
    /// a function template declared by its own `template <…>` (non-empty parameter
    /// list) at namespace scope: not a member, not a friend, not inside another template or a class.
    pub template_target: bool,
    /// for a method defined in a class body, the class scopes of the
    /// unqualified lookup and the enclosing namespace where it continues.
    pub class_scope: Option<ClassScope>,
    /// the normalized parameter list and overload qualifiers of the function declarator
    /// (`(int,const std::string&)const`)
    pub parameter_signature: Option<String>,
    /// `default` / `delete` for a definition by `= default` / `= delete`
    pub special_definition: Option<&'static str>,
    /// the template header and parameters, template parameters by position
    pub template_signature: Option<String>,
    /// the expressions of the `return` statements of a definition with an `auto` return
    /// type (JSON array, null for one the parser cannot write)
    /// see [`receiver_expr::returns_call_of`]
    pub returns_call_of: Option<usize>,
    /// see [`receiver_expr::calls_of_parameters`]
    pub parameter_calls: Option<String>,
    /// a constructor definition: in its class (a function without type named after it) or `C::C(…)`
    pub constructor: bool,
    /// see [`plain_name`]
    pub plain_name: bool,
    /// `TEST(Suite, Name) { … }` of googletest
    pub test_body: bool,
    pub return_exprs: Option<String>,
    /// the names of the type parameters of a template with one header of `typename`s
    /// the names a blanked macro among the template parameters writes before `::`
    /// (`ENABLE_IF(sizeof(L::collate) != 0)`): classes
    pub member_constraints: Vec<String>,
    /// see [`template_parameters_written`]
    pub template_parameters: Vec<String>,
    pub template_types: Option<Vec<String>>,
    /// the parameters of the declarator with a default argument
    pub default_arguments: usize,
    /// the only parse errors of the definition are calling-convention macros of its
    /// header (`void WINAPI C::m(…) {…}`); the body parsed cleanly
    pub macro_header: bool,
}

/// the innermost function declarator under `n` (a declaration, a definition or a
/// declarator), following the `declarator` fields (and the unnamed declarator child of a reference declarator).
fn function_declarator(n: Node) -> Option<Node> {
    let mut found = None;
    let mut node = Some(n);
    while let Some(current) = node {
        if current.kind() == "function_declarator" {
            found = Some(current);
        }
        node = current.child_by_field_name("declarator").or_else(|| {
            matches!(current.kind(), "reference_declarator" | "init_declarator" | "parenthesized_declarator")
                .then(|| {
                    let mut c = current.walk();
                    let inner = current.named_children(&mut c).find(|x| x.kind().ends_with("declarator"));
                    inner
                })
                .flatten()
        });
    }
    found
}

/// The identifier a parameter declarator declares (none for an abstract declarator).
fn declared_identifier(n: Node) -> Option<Node> {
    match n.kind() {
        "identifier" | "field_identifier" => Some(n),
        _ => {
            if let Some(d) = n.child_by_field_name("declarator") {
                return declared_identifier(d);
            }
            if !n.kind().ends_with("declarator") {
                return None;
            }
            let mut c = n.walk();
            let found = n.named_children(&mut c).find_map(declared_identifier);
            found
        }
    }
}

/// `(T1,T2,…)` followed by the `const`/`volatile`/`&`/`&&` qualifiers of the declarator:
/// each parameter without its name, default value and comments, tokens joined by a space only between two
/// identifier characters; `(void)` is `()`.
pub(crate) fn parameter_signature(n: Node, source: &[u8]) -> Option<String> {
    parameter_signature_with(n, source, &std::collections::HashMap::new())
}

/// Appends a token: a space only between two identifier characters of the tokens as written (`written`), the token
/// shown as `shown` (a template parameter as `#i`).
fn push_token(out: &mut String, last_written: &mut Option<char>, written: &str, shown: &str) {
    let joins = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if last_written.is_some_and(joins) && written.chars().next().is_some_and(joins) {
        out.push(' ');
    }
    out.push_str(shown);
    if let Some(c) = written.chars().last() {
        *last_written = Some(c);
    }
}

/// The leaves of `n` except the nodes of `skip` and comments, template parameters renamed by `names`.
fn signature_leaves(
    n: Node,
    source: &[u8],
    skip: &[usize],
    names: &std::collections::HashMap<String, String>,
    out: &mut String,
    last: &mut Option<char>,
) {
    // (`[[maybe_unused]] bool x` is a `bool`)
    if skip.contains(&n.id()) || matches!(n.kind(), "comment" | "attribute_declaration") {
        return;
    }
    if n.child_count() == 0 {
        let written = n.utf8_text(source).unwrap_or("");
        let shown = names.get(written).map(String::as_str).unwrap_or(written);
        push_token(out, last, written, shown);
        return;
    }
    let mut c = n.walk();
    for child in n.children(&mut c) {
        signature_leaves(child, source, skip, names, out, last);
    }
}

/// the `const` of the parameter itself (`const int n`, `T* const p`) is no part of the function's type: a
/// declaration may leave it out ([dcl.fct]/5).
fn without_own_const(written: String) -> String {
    if let Some(pointer) = written.strip_suffix("const").filter(|w| w.ends_with('*')) {
        return pointer.to_owned();
    }
    let own = !written.contains(['*', '&', '(', '[']) || written.rfind(['*', '&']).is_some_and(|at| written.rfind('>').is_some_and(|close| close > at)) && !written.contains('(');
    match written.strip_prefix("const ").filter(|_| own) {
        Some(rest) => rest.to_owned(),
        None if own => written.strip_suffix(" const").map(str::to_owned).unwrap_or(written),
        None => written,
    }
}

/// [`parameter_signature`] with the template parameters of `names` renamed.
fn parameter_signature_with(
    n: Node,
    source: &[u8],
    names: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let declarator = function_declarator(n)?;
    let list = declarator.child_by_field_name("parameters")?;
    let mut parameters: Vec<String> = Vec::new();
    let mut c = list.walk();
    for p in list.children(&mut c) {
        match p.kind() {
            "parameter_declaration" | "optional_parameter_declaration" | "variadic_parameter_declaration" => {
                let mut skip: Vec<usize> = Vec::new();
                if let Some(name) = p.child_by_field_name("declarator").and_then(declared_identifier) {
                    skip.push(name.id());
                }
                if let Some(default) = p.child_by_field_name("default_value") {
                    skip.push(default.id());
                    let mut d = p.walk();
                    let equals: Vec<usize> = p.children(&mut d).filter(|x| x.kind() == "=").map(|x| x.id()).collect();
                    skip.extend(equals);
                }
                let mut text = String::new();
                signature_leaves(p, source, &skip, names, &mut text, &mut None);
                parameters.push(without_own_const(text));
            }
            "..." => parameters.push("...".to_owned()),
            _ => {}
        }
    }
    if parameters == ["void"] {
        parameters.clear();
    }
    let mut out = format!("({})", parameters.join(","));
    let mut c = declarator.walk();
    for q in declarator.children(&mut c) {
        if matches!(q.kind(), "type_qualifier" | "ref_qualifier") {
            out.push_str(&q.utf8_text(source).unwrap_or("").split_whitespace().collect::<String>());
        }
    }
    Some(out)
}

/// the name a template parameter declares (none for an unnamed one).
fn template_parameter_name(p: Node, source: &[u8]) -> Option<String> {
    let named = match p.kind() {
        "type_parameter_declaration" | "variadic_type_parameter_declaration" => {
            let mut c = p.walk();
            let found = p.named_children(&mut c).find(|x| x.kind() == "type_identifier");
            found
        }
        "optional_type_parameter_declaration" => p.child_by_field_name("name"),
        "parameter_declaration" | "optional_parameter_declaration" | "variadic_parameter_declaration" => {
            p.child_by_field_name("declarator").and_then(declared_identifier)
        }
        "template_template_parameter_declaration" => {
            let mut c = p.walk();
            let inner = p.named_children(&mut c).filter(|x| x.kind() != "template_parameter_list").last();
            return inner.and_then(|x| template_parameter_name(x, source));
        }
        _ => None,
    };
    named.and_then(|x| x.utf8_text(source).ok()).map(str::to_owned)
}

/// the kind of a template parameter, without name and default value.
fn template_parameter_kind(p: Node, source: &[u8], names: &std::collections::HashMap<String, String>) -> String {
    match p.kind() {
        "type_parameter_declaration" | "optional_type_parameter_declaration" => "typename".to_owned(),
        "variadic_type_parameter_declaration" => "typename...".to_owned(),
        "template_template_parameter_declaration" => {
            let inner = p
                .child_by_field_name("parameters")
                .map(|list| {
                    let mut c = list.walk();
                    let kinds: Vec<String> =
                        list.named_children(&mut c).filter(|x| x.kind() != "comment").map(|x| template_parameter_kind(x, source, names)).collect();
                    kinds.join(",")
                })
                .unwrap_or_default();
            format!("template<{inner}>typename")
        }
        _ => {
            let mut skip: Vec<usize> = Vec::new();
            if let Some(name) = p.child_by_field_name("declarator").and_then(declared_identifier) {
                skip.push(name.id());
            }
            if let Some(default) = p.child_by_field_name("default_value") {
                skip.push(default.id());
                let mut d = p.walk();
                let equals: Vec<usize> = p.children(&mut d).filter(|x| x.kind() == "=").map(|x| x.id()).collect();
                skip.extend(equals);
            }
            let mut text = String::new();
            signature_leaves(p, source, &skip, names, &mut text, &mut None);
            text
        }
    }
}

/// for a function with its own `template <…>` (directly, or around the `friend`
/// declaration holding it; nested headers concatenated): `template<K0,…>` + head `requires` clause + the parameter
/// signature + trailing `requires` clause, the template parameters written `#i` by position. None without a header.
pub(crate) fn template_signature(n: Node, source: &[u8]) -> Option<String> {
    let mut parent = n.parent();
    if parent.is_some_and(|p| p.kind() == "friend_declaration") {
        parent = parent.and_then(|p| p.parent());
    }
    let mut headers = Vec::new();
    while let Some(p) = parent.filter(|p| p.kind() == "template_declaration") {
        headers.push(p);
        parent = p.parent();
    }
    if headers.is_empty() {
        return None;
    }
    headers.reverse();
    let mut names = std::collections::HashMap::new();
    for header in &headers {
        if let Some(list) = header.child_by_field_name("parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if let Some(name) = template_parameter_name(p, source) {
                    let index = names.len();
                    names.entry(name).or_insert_with(|| format!("#{index}"));
                }
            }
        }
    }
    let mut out = String::new();
    for header in &headers {
        let kinds: Vec<String> = header
            .child_by_field_name("parameters")
            .map(|list| {
                let mut c = list.walk();
                let kinds: Vec<String> = list
                    .named_children(&mut c)
                    .filter(|x| x.kind() != "comment")
                    .map(|x| template_parameter_kind(x, source, &names))
                    .collect();
                kinds
            })
            .unwrap_or_default();
        out.push_str(&format!("template<{}>", kinds.join(",")));
        let mut c = header.walk();
        for clause in header.children(&mut c).filter(|x| x.kind() == "requires_clause") {
            signature_leaves(clause, source, &[], &names, &mut out, &mut None);
        }
    }
    out.push_str(&parameter_signature_with(n, source, &names)?);
    if let Some(declarator) = function_declarator(n) {
        let mut c = declarator.walk();
        for clause in declarator.children(&mut c).filter(|x| x.kind() == "requires_clause") {
            signature_leaves(clause, source, &[], &names, &mut out, &mut None);
        }
    }
    Some(out)
}

/// Whether a function definition without a type is written `C::C(…)`.
/// a block around `at` declares a type `name` before it.
fn local_type(at: Node, name: &str, source: &[u8]) -> bool {
    let mut from = at;
    while let Some(p) = from.parent() {
        if p.kind() == "compound_statement" {
            let mut c = p.walk();
            let found = p.named_children(&mut c).take_while(|k| k.end_byte() <= from.start_byte()).any(|k| match k.kind() {
                "alias_declaration" | "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
                    k.child_by_field_name("name").is_some_and(|x| text(x, source) == name)
                }
                "type_definition" => {
                    let mut c = k.walk();
                    let found = k.children_by_field_name("declarator", &mut c).any(|d| text(d, source).split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == name));
                    found
                }
                "declaration" => k.child_by_field_name("type").and_then(|t| t.child_by_field_name("body").and(t.child_by_field_name("name"))).is_some_and(|x| text(x, source) == name),
                "using_declaration" => using_name(k, source) == name,
                _ => false,
            });
            if found {
                return true;
            }
        }
        from = p;
    }
    false
}

/// The function is written with a plain name (`f(…)`, `LIVE_TEST(…)`), of no class.
fn plain_name(n: Node) -> bool {
    function_declarator(n).and_then(|d| d.child_by_field_name("declarator")).is_some_and(|name| name.kind() == "identifier")
}

/// `TEST(Suite, Name) { … }`: the body of a member function of a class derived from `testing::Test` alone
/// (also the forms with a fixture: their unqualified names are left to the pass that knows the fixture).
fn test_body(n: Node, source: &[u8]) -> bool {
    // (`TEST_GROUP(Suite) { … }` of CppUTest: the names of the group come first)
    function_declarator(n).and_then(|d| d.child_by_field_name("declarator"))
        .is_some_and(|name| matches!(text(name, source).as_str(), "TEST" | "TEST_F" | "TEST_P" | "TYPED_TEST" | "TYPED_TEST_P" | "GTEST_TEST"))
        && !source.windows(11).any(|w| w == b"TEST_GROUP(")
}

/// The members of `testing::Test` a test may call without an object.
const TEST_MEMBERS: [&str; 12] = ["HasFailure", "HasFatalFailure", "HasNonfatalFailure", "IsSkipped", "RecordProperty", "SetUp", "TearDown", "SetUpTestSuite",
    "TearDownTestSuite", "SetUpTestCase", "TearDownTestCase", "TestBody"];

fn constructor_name(n: Node, source: &[u8]) -> bool {
    let Some(name) = function_declarator(n).and_then(|d| d.child_by_field_name("declarator")) else { return false };
    let written: String = text(name, source).split_whitespace().collect();
    let mut segments = written.rsplit("::");
    let (Some(last), Some(class)) = (segments.next(), segments.next()) else { return false };
    last == class.split('<').next().unwrap_or(class)
}

/// `T`, `U` of `template <typename T, class U>` right above the function; None for any
/// other parameter (a value, a pack, a constrained or defaulted type, a template) or a second header.
fn template_types(n: Node, source: &[u8]) -> Option<Vec<String>> {
    let header = n.parent().filter(|p| p.kind() == "template_declaration")?;
    if header.parent().is_some_and(|p| p.kind() == "template_declaration") {
        return None;
    }
    let list = header.child_by_field_name("parameters")?;
    let mut c = list.walk();
    list.named_children(&mut c)
        .filter(|x| x.kind() != "comment")
        .map(|p| (p.kind() == "type_parameter_declaration").then(|| template_parameter_name(p, source)).flatten())
        .collect()
}

/// the name of every parameter of the template headers right above `n`, packs and values included;
/// None when there is no header.
fn template_names(n: Node, source: &[u8]) -> Option<Vec<String>> {
    let mut header = n.parent().filter(|p| p.kind() == "template_declaration");
    header?;
    let mut names = Vec::new();
    while let Some(h) = header {
        if let Some(list) = h.child_by_field_name("parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let mut pending = vec![p];
                while let Some(x) = pending.pop() {
                    if matches!(x.kind(), "type_identifier" | "identifier") {
                        names.push(text(x, source));
                        break;
                    }
                    // the declared name comes last (`Concept T`, `int N`), before a default
                    let mut c = x.walk();
                    let kids: Vec<Node> = x.named_children(&mut c).filter(|k| Some(k.id()) != x.child_by_field_name("default_type").map(|d| d.id())
                        && Some(k.id()) != x.child_by_field_name("default_value").map(|d| d.id()) && Some(k.id()) != x.child_by_field_name("type").map(|d| d.id())).collect();
                    pending.extend(kids);
                }
            }
        }
        header = h.parent().filter(|p| p.kind() == "template_declaration");
    }
    Some(names)
}

/// `default` for the identifier `default`, `delete` for
/// `delete` or `delete("reason")` (a parenthesized string literal, C++26).
pub(crate) fn special_value(value: Node, source: &[u8]) -> Option<&'static str> {
    match (value.kind(), value.utf8_text(source).unwrap_or("").trim()) {
        ("identifier", "default") => Some("default"),
        ("delete_expression", "delete") => Some("delete"),
        ("delete_expression", _) => {
            let mut c = value.walk();
            let named: Vec<Node> = value.named_children(&mut c).collect();
            let [reason] = named[..] else { return None };
            if reason.kind() != "parenthesized_expression" {
                return None;
            }
            let mut c = reason.walk();
            let inner: Vec<Node> = reason.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
            let [literal] = inner[..] else { return None };
            matches!(literal.kind(), "string_literal" | "concatenated_string" | "raw_string_literal").then_some("delete")
        }
        _ => None,
    }
}

/// `default` / `delete` for a definition by `= default` / `= delete` (also
/// `= delete("reason")`, and a member declared that way in its class).
fn special_definition(n: Node, source: &[u8]) -> Option<&'static str> {
    let mut c = n.walk();
    match n.kind() {
        "function_definition" => {
            let found = n.children(&mut c).find_map(|x| match x.kind() {
                "default_method_clause" => Some("default"),
                "delete_method_clause" => Some("delete"),
                _ => None,
            });
            found
        }
        "declaration" => {
            let value = n
                .child_by_field_name("declarator")
                .filter(|d| d.kind() == "init_declarator")
                .and_then(|d| d.child_by_field_name("value"))?;
            special_value(value, source)
        }
        // `R m(…) = delete("reason");` in a class body
        "field_declaration" => {
            function_declarator(n)?;
            let value = n.child_by_field_name("default_value")?;
            (value.kind() == "delete_expression").then(|| special_value(value, source)).flatten()
        }
        _ => None,
    }
}

/// the class scopes around an in-class method definition.
pub(crate) struct ClassScope {
    /// the namespace enclosing the outermost class (`a::b`, empty for the global namespace)
    pub namespace: String,
    /// names declared by the enclosing classes (members, nested types, enumerators, class names) and by the
    /// enclosing `template <…>` parameter lists
    pub members: HashSet<String>,
    /// why the class scopes cannot be proven not to declare a name (a base class, a `using`, a parse error)
    pub unproven: Option<&'static str>,
    /// the byte ranges of the enclosing class bodies
    pub bodies: Vec<(usize, usize)>,
}
/// a parse error of a class body that may hide a member of the class. An error the grammar makes
/// on pointer-to-member syntax (`::*`, `->*` on its lines, no macro-like upper-case name there, no brace in it) inside
/// the body of a member function or of a named nested class cannot; any other error, and a missing `}`, can.
/// an error node within a line that is only a Qt access label
fn qt_label_error(n: Node, source: &[u8]) -> bool {
    let start = source[..n.start_byte()].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let end = source[n.end_byte()..].iter().position(|&b| b == b'\n').map_or(source.len(), |i| n.end_byte() + i);
    let lines = String::from_utf8_lossy(&source[start..end]);
    !lines.contains('\n') && qt_access_label(lines.trim())
}

/// `[public|protected|private] (Q_SIGNALS|Q_SLOTS|signals|slots):`, the macro possibly blanked
fn qt_access_label(line: &str) -> bool {
    let Some(label) = line.strip_suffix(':') else { return false };
    let words: Vec<&str> = label.split_whitespace().collect();
    let qt = |w: &str| matches!(w, "Q_SIGNALS" | "Q_SLOTS" | "signals" | "slots");
    match words[..] {
        // the label's macro already blanked: only the colon is left
        [] => true,
        [access] if matches!(access, "public" | "protected" | "private") => true,
        [one] => qt(one),
        [access, one] => matches!(access, "public" | "protected" | "private") && qt(one),
        _ => false,
    }
}

pub(crate) fn class_body_uncertain(body: Node, source: &[u8]) -> bool {
    fn walk(n: Node, source: &[u8], contained: bool) -> bool {
        if !n.has_error() {
            return false;
        }
        if n.is_missing() {
            return !contained || n.kind() == "}";
        }
        if n.is_error() {
            // a Qt access label (`Q_SIGNALS:`, `public Q_SLOTS:`, `signals:`) alone on its line
            if qt_label_error(n, source) {
                return false;
            }
            if !contained {
                return true;
            }
            let t = String::from_utf8_lossy(&source[n.start_byte()..n.end_byte()]);
            // the source lines of the error: pointer-to-member syntax, which the grammar misreads
            let start = source[..n.start_byte()].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
            let end = source[n.end_byte()..].iter().position(|&b| b == b'\n').map_or(source.len(), |i| n.end_byte() + i);
            let lines = String::from_utf8_lossy(&source[start..end]);
            let macro_like = lines
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|w| w.len() > 1 && w.starts_with(|c: char| c.is_ascii_uppercase()) && w.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'));
            return t.contains('{') || t.contains('}') || macro_like || !(lines.contains("::*") || lines.contains("->*"));
        }
        let mut c = n.walk();
        let children: Vec<Node> = n.children(&mut c).collect();
        children.into_iter().any(|child| {
            let inner = contained
                || n.kind() == "function_definition" && n.child_by_field_name("body").is_some_and(|b| b.id() == child.id())
                || matches!(n.kind(), "class_specifier" | "struct_specifier" | "union_specifier")
                    && n.child_by_field_name("name").is_some()
                    && n.child_by_field_name("body").is_some_and(|b| b.id() == child.id());
            walk(child, source, inner)
        })
    }
    let mut c = body.walk();
    let children: Vec<Node> = body.children(&mut c).collect();
    children.into_iter().any(|child| walk(child, source, false))
}

/// the names a class body declares; `using` or an error leaves it unproven.
/// the name of the class the type node `t` defines (`struct X {…}`; `_anonymous@byte`, as the visitor names it,
/// without one); None for a type written elsewhere.
pub(crate) fn defined_class(t: Node, source: &[u8]) -> Option<String> {
    if !matches!(t.kind(), "class_specifier" | "struct_specifier" | "union_specifier") || t.child_by_field_name("body").is_none() {
        return None;
    }
    Some(t.child_by_field_name("name").map_or_else(|| format!("_anonymous@{}", t.start_byte()), |name| text(name, source)))
}

/// the parameters of the template headers right above `n`, outermost first: `kind|name|default` with the
/// kind `type`, `value` or `template`, followed by `...` for a pack; empty when there is no header or for `template <>`.
pub(crate) fn template_parameters_written(n: Node, source: &[u8]) -> Vec<String> {
    let mut headers = Vec::new();
    let mut header = n.parent().filter(|p| p.kind() == "template_declaration");
    while let Some(h) = header {
        headers.push(h);
        header = h.parent().filter(|p| p.kind() == "template_declaration");
    }
    let mut out = Vec::new();
    for list in headers.into_iter().rev().filter_map(|h| h.child_by_field_name("parameters")) {
        let mut c = list.walk();
        for p in list.named_children(&mut c).filter(|p| p.kind() != "comment") {
            // (`Concept T` is read as a value: the server knows the concepts of the repository by their absence among the types)
            let kind = match p.kind() {
                "type_parameter_declaration" | "optional_type_parameter_declaration" => "type",
                "variadic_type_parameter_declaration" => "type...",
                "template_template_parameter_declaration" => "template",
                "variadic_parameter_declaration" => "value...",
                _ => "value",
            };
            let default = p.child_by_field_name("default_type").or_else(|| p.child_by_field_name("default_value"))
                .map(|d| text(d, source).split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
            // (`Drawable T`: the written "type" of the value, to tell a concept from a type)
            let of = if kind.starts_with("value") { p.child_by_field_name("type").map(|t| compact_type(t, source)).unwrap_or_default() } else { String::new() };
            out.push(format!("{kind}|{}|{default}|{of}", template_parameter_name(p, source).unwrap_or_default()));
        }
    }
    out
}

/// the bases of the class `n` as written (`Comparable<User>`, `Bases...`), without access and `virtual`.
/// the `requires` clauses of the template headers right above `n`.
fn header_requires(n: Node, source: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut header = n.parent().filter(|p| p.kind() == "template_declaration");
    while let Some(h) = header {
        let mut c = h.walk();
        for clause in h.named_children(&mut c).filter(|c| c.kind() == "requires_clause") {
            let written = text(clause, source);
            out.push(written.trim_start_matches("requires").split_whitespace().collect::<Vec<_>>().join(" "));
        }
        header = h.parent().filter(|p| p.kind() == "template_declaration");
    }
    out
}

fn written_bases(n: Node, source: &[u8]) -> Vec<String> {
    let mut c = n.walk();
    let Some(clause) = n.children(&mut c).find(|x| x.kind() == "base_class_clause") else { return Vec::new() };
    let mut written = text(clause, source);
    while let (Some(open), true) = (written.find("/*"), written.contains("*/")) {
        let close = written[open..].find("*/").map_or(written.len(), |i| open + i + 2);
        written.replace_range(open..close, " ");
    }
    let written: Vec<&str> = written.lines().map(|l| l.split("//").next().unwrap_or("")).filter(|l| !l.trim_start().starts_with('#')).collect();
    let written = written.join(" ");
    let (mut depth, mut parts, mut current) = (0i32, Vec::new(), String::new());
    for ch in written.trim().trim_start_matches(':').chars() {
        match ch {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    parts.push(current);
    parts.iter().map(|p| p.split_whitespace().filter(|w| !matches!(*w, "public" | "private" | "protected" | "virtual")).collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty()).collect()
}

fn class_members(body: Node, source: &[u8], names: &mut HashSet<String>, unproven: &mut Option<&'static str>) {
    let mut c = body.walk();
    for child in body.named_children(&mut c) {
        match child.kind() {
            "field_declaration" | "declaration" | "function_definition" => {
                let mut d = child.walk();
                for declarator in child.children_by_field_name("declarator", &mut d) {
                    if let Some(name) = declared_name(declarator, source) {
                        names.insert(name);
                    }
                }
                if let Some(kind) = child.child_by_field_name("type") {
                    type_members(kind, source, names);
                    // R2-CPP-09: the members of an anonymous union or struct are members of the class
                    if child.child_by_field_name("declarator").is_none() && kind.child_by_field_name("name").is_none()
                        && matches!(kind.kind(), "union_specifier" | "struct_specifier" | "class_specifier")
                    {
                        if let Some(inner) = kind.child_by_field_name("body") {
                            class_members(inner, source, names, unproven);
                        }
                    }
                }
            }
            "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
                type_members(child, source, names)
            }
            "type_definition" | "alias_declaration" => declaration_names(child, source, names),
            "using_declaration" => *unproven = unproven.or(Some("class_scope_unproven")),
            "ERROR" if qt_label_error(child, source) => {}
            "ERROR" => *unproven = unproven.or(Some("class_scope_unproven")),
            "template_declaration" | "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif"
            | "preproc_elifdef" => class_members(child, source, names, unproven),
            _ => {}
        }
    }
}
/// the name of a nested type and, for an unscoped enum, its enumerators.
fn type_members(kind: Node, source: &[u8], names: &mut HashSet<String>) {
    if !matches!(kind.kind(), "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier") {
        return;
    }
    if let Some(name) = kind.child_by_field_name("name") {
        names.insert(text(name, source));
    }
    let scoped = kind.kind() == "enum_specifier" && {
        let mut c = kind.walk();
        let found = kind.children(&mut c).any(|x| matches!(x.kind(), "class" | "struct"));
        found
    };
    if kind.kind() == "enum_specifier" && !scoped {
        if let Some(list) = kind.child_by_field_name("body") {
            let mut c = list.walk();
            for enumerator in list.named_children(&mut c).filter(|e| e.kind() == "enumerator") {
                if let Some(name) = enumerator.child_by_field_name("name") {
                    names.insert(text(name, source));
                }
            }
        }
    }
}
/// every identifier of a template parameter list (more names only make the lookup
/// more conservative).
fn identifiers(n: Node, source: &[u8], names: &mut HashSet<String>) {
    if matches!(n.kind(), "identifier" | "type_identifier") {
        names.insert(text(n, source));
    }
    let mut c = n.walk();
    for child in n.named_children(&mut c) {
        identifiers(child, source, names);
    }
}
/// the class scope of a class definition `n` for the lookup from its out-of-class
/// member definitions. Unproven: a class template or a member of one (dependent names and bases), a nested or local
/// class (the enclosing class or block scopes come before the namespaces), a body with errors, a `using`, an
/// `#include` or an anonymous class/union member in the body.
pub(crate) fn class_lookup(n: Node, source: &[u8], bases: usize) -> Option<ClassLookup> {
    let body = n.child_by_field_name("body")?;
    let mut members = HashSet::new();
    let mut unproven = None;
    if let Some(name) = n.child_by_field_name("name") {
        let name = text(name, source);
        members.insert(name.rsplit("::").next().unwrap_or(&name).to_owned());
    }
    // errors that are only calling-convention macros of member declarations
    // only an error that may hide a member
    let uncertain = class_body_uncertain(body, source);
    let convention = uncertain && only_convention_macros(body, None);
    if uncertain && !convention {
        unproven = Some("class_scope_unproven");
    }
    class_members(body, source, &mut members, &mut unproven);
    fn hidden_members(n: Node, unproven: &mut Option<&'static str>) {
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            match child.kind() {
                "preproc_include" | "preproc_call" => *unproven = unproven.or(Some("class_scope_unproven")),
                // an anonymous struct/union member: its members are members of the class
                "field_declaration" if child.child_by_field_name("declarator").is_none()
                    && child.child_by_field_name("type").is_some_and(|t| {
                        matches!(t.kind(), "class_specifier" | "struct_specifier" | "union_specifier")
                            && t.child_by_field_name("name").is_none()
                    }) =>
                {
                    *unproven = unproven.or(Some("class_scope_unproven"))
                }
                "template_declaration" | "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif"
                | "preproc_elifdef" => hidden_members(child, unproven),
                _ => {}
            }
        }
    }
    hidden_members(body, &mut unproven);
    let mut parent = n.parent();
    while let Some(p) = parent {
        match p.kind() {
            "template_declaration" => unproven = unproven.or(Some("template_class")),
            "class_specifier" | "struct_specifier" | "union_specifier" => unproven = unproven.or(Some("nested_class")),
            "function_definition" | "lambda_expression" | "compound_statement" => {
                unproven = unproven.or(Some("local_class"))
            }
            "ERROR" => unproven = unproven.or(Some("class_scope_unproven")),
            _ => {}
        }
        parent = p.parent();
    }
    if convention {
        unproven = unproven.or(Some("convention_macro"));
    }
    let mut members: Vec<String> = members.into_iter().collect();
    members.sort();
    let mut fields = Vec::new();
    let mut field_cv = Vec::new();
    field_types(body, source, &mut fields, &mut field_cv);
    let mut usings = Vec::new();
    let mut using_paths = Vec::new();
    let mut pending = vec![body];
    while let Some(x) = pending.pop() {
        let mut c = x.walk();
        for child in x.named_children(&mut c) {
            match child.kind() {
                "using_declaration" => {
                    usings.push(using_name(child, source));
                    let written = text(child, source).split_whitespace().collect::<Vec<_>>().join(" ");
                    let written = written.trim_start_matches("using ").trim_end_matches(';').trim();
                    if !written.starts_with("namespace ") {
                        using_paths.extend(written.split(',').map(|w| w.trim().trim_start_matches("typename ").to_owned()));
                    }
                }
                "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" | "preproc_elifdef" => pending.push(child),
                _ => {}
            }
        }
    }
    usings.sort();
    usings.dedup();
    let members_known = !(uncertain && !convention) && {
        let mut hidden = None;
        fn includes(n: Node, hidden: &mut Option<&'static str>) {
            let mut c = n.walk();
            for child in n.named_children(&mut c) {
                match child.kind() {
                    "preproc_include" | "preproc_call" => *hidden = Some(""),
                    k if k.starts_with("preproc_if") || k.starts_with("preproc_el") => includes(child, hidden),
                    _ => {}
                }
            }
        }
        includes(body, &mut hidden);
        hidden.is_none()
    };
    Some(ClassLookup { members, unproven, bases, fields, field_cv, template_types: template_types(n, source), template_names: template_names(n, source), usings,
        conditions: conditions(n, source), using_paths, parameters: template_parameters_written(n, source), written_bases: written_bases(n, source), members_known, asks: header_requires(n, source) })
}
/// shared with C.
use codegraph_parser_api::cfamily_attributes::only_convention_macros;
/// the parameters of the function declarator under `n` with a default argument.
fn default_arguments(n: Node) -> usize {
    let Some(list) = function_declarator(n).and_then(|d| d.child_by_field_name("parameters")) else { return 0 };
    let mut c = list.walk();
    let count = list.named_children(&mut c).filter(|p| p.child_by_field_name("default_value").is_some()).count();
    count
}
/// the class type a data member's type names: `D` or `a::D` (no template
/// arguments), or the single type argument of `std::unique_ptr<…>`/`std::shared_ptr<…>` (then true: a pointer).
fn field_class_type(t: Node, source: &[u8]) -> Option<(String, bool)> {
    let plain = |x: Node| -> Option<String> {
        let name: String = text(x, source).split_whitespace().collect();
        (matches!(x.kind(), "type_identifier" | "qualified_identifier")
            && !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':'))
        .then_some(name)
    };
    // `std::unique_ptr<D>` is a qualified_identifier whose name is a template_type (or a template_type when written
    // without scope): read from the text
    let written = text(t, source);
    if written.contains('<') {
        if !matches!(t.kind(), "template_type" | "qualified_identifier") {
            return None;
        }
        let compact: String = written.split_whitespace().collect::<Vec<_>>().join(" ");
        let compact = compact.trim_start_matches("::");
        let smart = ["std::unique_ptr", "std::shared_ptr"].iter().find_map(|smart| {
            let rest = compact.strip_prefix(smart)?.trim_start();
            rest.strip_prefix('<')?.strip_suffix('>')
        });
        // a class template type with written arguments (`Box<Item>`)
        let Some(inner) = smart else {
            let shown = compact_type(t, source);
            return (!shown.starts_with("std::") && class_like(&shown) && !shown.contains('|')).then_some((shown, false));
        };
        let inner = inner.trim();
        let inner = inner.strip_prefix("const ").unwrap_or(inner).trim();
        let name: String = inner.split_whitespace().collect();
        return (!name.is_empty()
            && name != "const"
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':'))
        .then_some((name, true));
    }
    plain(t).map(|d| (d, false))
}
/// the class-typed data members of a class body (see [`ClassLookup::fields`]).
fn field_types(body: Node, source: &[u8], out: &mut Vec<String>, cv: &mut Vec<String>) {
    let mut c = body.walk();
    for child in body.named_children(&mut c) {
        match child.kind() {
            "field_declaration" => {
                let Some((class, smart)) = child.child_by_field_name("type").and_then(|t| field_class_type(t, source))
                else {
                    continue;
                };
                let mut d = child.walk();
                for declarator in child.children_by_field_name("declarator", &mut d) {
                    let (inner, kind) = match declarator.kind() {
                        "field_identifier" => (Some(declarator), if smart { "ptr" } else { "val" }),
                        "pointer_declarator" if !smart => (declarator.child_by_field_name("declarator"), "ptr"),
                        "reference_declarator" => {
                            let mut r = declarator.walk();
                            let inner = declarator.named_children(&mut r).next();
                            (inner, if smart { "ptr" } else { "val" })
                        }
                        _ => (None, ""),
                    };
                    if let Some(name) = inner.filter(|x| x.kind() == "field_identifier") {
                        let name = text(name, source);
                        let inherit = kind == "val" && declarator.kind() != "reference_declarator";
                        if let Some(ty) = child.child_by_field_name("type") {
                            let mode = if smart { "unknown" } else { object_cv(ty, source, inherit) };
                            cv.push(format!("{name}|{mode}"));
                        }
                        out.push(format!("{name}|{kind}|{class}"));
                    }
                }
            }
            "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" | "preproc_elifdef" => {
                field_types(child, source, out, cv)
            }
            _ => {}
        }
    }
}
// Qualifiers on a pointer declarator qualify the pointer,
// not the object reached by ->. Inspect siblings of the type node only.
fn object_cv(ty: Node, source: &[u8], inherit: bool) -> &'static str {
    let Some(decl) = ty.parent() else { return "unknown" };
    let mut inherited = inherit;
    let mut constant = false;
    let mut cursor = decl.walk();
    for token in decl.children(&mut cursor) {
        match token.kind() {
            "type_qualifier" | "storage_class_specifier" | "mutable" | "static" => {
                match token.utf8_text(source).unwrap_or("") {
                    "volatile" => return "volatile",
                    "const" => constant = true,
                    "mutable" | "static" => inherited = false,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if constant { "const" } else if inherited { "inherit" } else { "plain" }
}

// Only the standard lvalue adapter on *this has this meaning. Do not
// transfer it to arbitrary wrappers with the same leaf name.
fn as_const_this(expr: Node, source: &[u8]) -> bool {
    if expr.kind() != "call_expression" || argument_count(expr) != Some(1) {
        return false;
    }
    let Some(f) = expr.child_by_field_name("function") else { return false };
    if !matches!(compact_type(f, source).as_str(), "std::as_const" | "::std::as_const") {
        return false;
    }
    let Some(arg) = expr.child_by_field_name("arguments").and_then(|a| a.named_child(0)) else { return false };
    arg.kind() == "pointer_expression"
        && arg.child_by_field_name("operator").is_some_and(|op| op.utf8_text(source) == Ok("*"))
        && arg.child_by_field_name("argument").is_some_and(|n| n.kind() == "this")
}

// An oversized literal can select different types on ILP32 and LP64.
// Do not guess its type from a suffix alone.
fn literal_type(raw: &str) -> &'static str {
    let t = raw.to_ascii_lowercase().replace('\'', "");
    let hex = t.starts_with("0x");
    if t.contains('.') || (if hex { t.contains('p') } else { t.contains('e') }) {
        if t.contains('_') { return "?"; }
        return if t.ends_with('f') { "float" } else if t.ends_with('l') { "long double" } else { "double" };
    }
    let digits = t.trim_end_matches(['u', 'l']);
    let suffix = &t[digits.len()..];
    let (radix, body) = if hex { (16, &digits[2..]) }
        else if let Some(binary) = digits.strip_prefix("0b") { (2, binary) }
        else if digits.starts_with('0') { (8, digits) }
        else { (10, digits) };
    let Ok(value) = u64::from_str_radix(body, radix) else { return "?" };
    match suffix {
        "" if value <= i32::MAX as u64 => "int",
        "u" if value <= u32::MAX as u64 => "unsigned",
        "l" if value <= i32::MAX as u64 => "long",
        "ul" | "lu" if value <= u32::MAX as u64 => "unsigned long",
        "ll" if value <= i64::MAX as u64 => "long long",
        "ull" | "llu" => "unsigned long long",
        _ => "?",
    }
}


/// the receiver of a member call `function` (`f->m`, `f.m`, `this->f->m`,
/// `this->m`): (`f` or `this`, through `->`); a name declared in the function (`locals`) is not a member.
fn member_receiver(function: Node, source: &[u8], locals: &HashSet<String>) -> Option<(String, bool)> {
    if function.kind() != "field_expression"
        || function.child_by_field_name("field").is_none_or(|f| f.kind() != "field_identifier")
    {
        return None;
    }
    let arrow = |x: Node| x.child_by_field_name("operator").is_some_and(|o| o.utf8_text(source) == Ok("->"));
    let argument = function.child_by_field_name("argument")?;
    // `(*this).m()` is `this->m()`
    if let Some(inner) = dereferenced(argument, source) {
        if !arrow(function) && inner.kind() == "this" {
            return Some(("this".to_owned(), true));
        }
        return None;
    }
    if !arrow(function) && as_const_this(argument, source) {
        return Some(("std::as_const(*this)".to_owned(), false));
    }
    let name = match argument.kind() {
        "this" => "this".to_owned(),
        "identifier" => {
            let name = text(argument, source);
            if locals.contains(&name) {
                return None;
            }
            name
        }
        "field_expression"
            if arrow(argument)
                && argument.child_by_field_name("argument").is_some_and(|a| a.kind() == "this")
                && argument.child_by_field_name("field").is_some_and(|f| f.kind() == "field_identifier") =>
        {
            text(argument.child_by_field_name("field")?, source)
        }
        _ => return None,
    };
    Some((name, arrow(function)))
}
/// the number of arguments of a call (None with a pack expansion or an error).
fn argument_count(call: Node) -> Option<usize> {
    let list = call.child_by_field_name("arguments")?;
    if list.kind() != "argument_list" || list.has_error() {
        return None;
    }
    let mut c = list.walk();
    let arguments: Vec<Node> = list.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
    (!arguments.iter().any(|x| x.kind() == "parameter_pack_expansion")).then_some(arguments.len())
}
/// `log(level, format, args...)`: how many arguments come before the first pack.
fn arguments_before_pack(call: Node) -> Option<usize> {
    let list = call.child_by_field_name("arguments").filter(|l| l.kind() == "argument_list" && !l.has_error())?;
    let mut c = list.walk();
    let found = list.named_children(&mut c).filter(|x| x.kind() != "comment").position(|x| x.kind() == "parameter_pack_expansion");
    found
}
/// the operand of `(*x)` (parentheses around a dereference).
fn dereferenced<'a>(argument: Node<'a>, source: &[u8]) -> Option<Node<'a>> {
    if argument.kind() != "parenthesized_expression" {
        return None;
    }
    let inner = argument.named_child(0)?;
    (inner.kind() == "pointer_expression" && inner.child_by_field_name("operator").is_some_and(|o| o.utf8_text(source) == Ok("*")))
        .then(|| inner.child_by_field_name("argument"))
        .flatten()
}
/// The identifier a declarator declares, with the pointer and reference wrappers on the way.
fn declarator_shape<'a>(d: Node<'a>) -> Option<(Node<'a>, usize, bool, Option<Node<'a>>)> {
    let (mut n, mut pointers, mut reference, mut value) = (d, 0usize, false, None);
    for _ in 0..16 {
        match n.kind() {
            "identifier" => return Some((n, pointers, reference, value)),
            "init_declarator" => {
                value = n.child_by_field_name("value");
                n = n.child_by_field_name("declarator")?;
            }
            // (an array is used as a pointer to its first element)
            "pointer_declarator" | "array_declarator" => {
                pointers += 1;
                n = n.child_by_field_name("declarator")?;
            }
            "parenthesized_declarator" => n = n.named_child(0)?,
            "reference_declarator" => {
                reference = true;
                let mut c = n.walk();
                let next = n.named_children(&mut c).next()?;
                n = next;
            }
            _ => return None,
        }
    }
    None
}
/// A declaration-like node (`declaration`, `parameter_declaration`, `for_range_loop`, …) declaring `name`: its
/// declarator shape and its type node.
fn declares<'a>(decl: Node<'a>, name: &str, source: &[u8]) -> Option<(Node<'a>, usize, bool, Option<Node<'a>>)> {
    let ty = decl.child_by_field_name("type")?;
    let mut c = decl.walk();
    let found = decl.children_by_field_name("declarator", &mut c).find_map(|d| {
        // T x(arg) can be parsed as a function declaration. A bare arg
        // naming a value parameter of this function cannot be a type.
        if d.kind() == "function_declarator" && decl.kind() == "declaration"
            && d.child_by_field_name("declarator").is_some_and(|id| id.kind() == "identifier" && id.utf8_text(source) == Ok(name))
        {
            let list = d.child_by_field_name("parameters")?;
            let param = list.named_child(0)?;
            if list.named_child_count() == 1 && param.kind() == "parameter_declaration"
                && param.named_child_count() == 1 && param.child_by_field_name("type")?.kind() == "type_identifier"
            {
                let arg = text(param, source);
                let params = function_declarator(enclosing_definition(decl)?)?.child_by_field_name("parameters")?;
                let mut cursor = params.walk();
                if params.named_children(&mut cursor).any(|p| {
                    p.child_by_field_name("declarator").and_then(declarator_shape)
                        .is_some_and(|(id, _, _, _)| id.utf8_text(source) == Ok(arg.as_str()))
                }) {
                    return Some((0, false, Some(list)));
                }
            }
            // `File out(path, File::Mode::text);` in a block: no function is declared there with
            // parameters that are all unnamed and none of a built-in type
            let mut cursor = list.walk();
            let unnamed = list.named_child_count() > 0 && list.named_children(&mut cursor).all(|p| {
                // (`File out(names[i]);`)
                p.kind() == "parameter_declaration" && p.child_by_field_name("declarator").is_none_or(|d| d.kind() == "abstract_array_declarator" && d.child_by_field_name("size").is_some())
                    && p.child_by_field_name("type").is_some_and(|t| matches!(t.kind(), "type_identifier" | "qualified_identifier"))
            });
            if unnamed && decl.parent().is_some_and(|p| matches!(p.kind(), "compound_statement" | "case_statement" | "init_statement") || is_branch(p.kind()) && in_body(p)) {
                return Some((0, false, Some(list)));
            }
            return None;
        }
        let (id, pointers, reference, value) = declarator_shape(d)?;
        (text(id, source) == name).then_some((pointers, reference, value))
    });
    found.map(|(pointers, reference, value)| (ty, pointers, reference, value))
}
/// the declaration of type `ty` declares one array (`T x[N]`, `T (&x)[N]`), no parameter `T x[]`.
fn declares_array(ty: Node) -> bool {
    let Some(decl) = ty.parent() else { return false };
    let mut c = decl.walk();
    let all: Vec<Node> = decl.children_by_field_name("declarator", &mut c).collect();
    let [one] = all[..] else { return false };
    let one = if one.kind() == "init_declarator" { one.child_by_field_name("declarator").unwrap_or(one) } else { one };
    one.kind() == "array_declarator" && (!decl.kind().contains("parameter") || one.child_by_field_name("declarator").is_some_and(|d| d.kind() == "parenthesized_declarator"))
}
/// The node is in the body of a function.
fn in_body(n: Node) -> bool {
    let mut p = n.parent();
    while let Some(x) = p {
        match x.kind() {
            "compound_statement" => return true,
            "declaration_list" | "field_declaration_list" | "translation_unit" => return false,
            _ => p = x.parent(),
        }
    }
    false
}
/// the declarations of the block `x` before `from`, its child on the way to the site, nearest first: a
/// block, a `case`, a branch of the preprocessor (the branches `from` is an alternative of hold others). The declarations of a
/// preprocessor group before the site come together: one of each branch.
fn block_declarations<'a>(x: Node<'a>, from: Node<'a>) -> Vec<Vec<Node<'a>>> {
    let holds = matches!(x.kind(), "compound_statement" | "case_statement")
        || is_branch(x.kind()) && x.child_by_field_name("alternative").is_none_or(|a| a.id() != from.id());
    if !holds {
        return Vec::new();
    }
    fn inside<'a>(group: Node<'a>, out: &mut Vec<Node<'a>>) {
        let mut c = group.walk();
        for k in group.named_children(&mut c) {
            if k.kind() == "declaration" {
                out.push(k);
            } else if is_branch(k.kind()) {
                inside(k, out);
            }
        }
    }
    let mut c = x.walk();
    let mut out: Vec<Vec<Node>> = Vec::new();
    for k in x.named_children(&mut c).filter(|k| k.end_byte() <= from.start_byte()) {
        if k.kind() == "declaration" {
            out.push(vec![k]);
        } else if is_branch(k.kind()) {
            let mut group = Vec::new();
            inside(k, &mut group);
            if !group.is_empty() {
                out.push(group);
            }
        }
    }
    out.reverse();
    out
}
/// The declaration of `name` in one element of [`block_declarations`]: None when none declares it, Some(None) when the branches of a
/// group give it different types.
fn declared_together<'a>(group: &[Node<'a>], name: &str, source: &[u8]) -> Option<Option<Declared<'a>>> {
    let found: Vec<_> = group.iter().filter_map(|k| declares(*k, name, source)).collect();
    let last = *found.last()?;
    Some(found.iter().all(|d| compact_type(d.0, source) == compact_type(last.0, source) && d.1 == last.1).then_some(last))
}
type Declared<'a> = (Node<'a>, usize, bool, Option<Node<'a>>);
/// the nearest declaration of `name` visible at `at` inside the function definition
/// `function` (enclosing blocks before the site, `for`/`if`/`switch` initializers, the range variable, then the
/// parameters): (type node, pointers, reference, initializer).
fn local_declaration<'a>(
    name: &str,
    at: Node<'a>,
    function: Node<'a>,
    source: &[u8],
) -> Option<(Node<'a>, usize, bool, Option<Node<'a>>)> {
    let mut from = at;
    let mut p = at.parent();
    while let Some(x) = p {
        if x.id() == function.id() {
            break;
        }
        for group in block_declarations(x, from) {
            if let Some(found) = declared_together(&group, name, source) {
                return found;
            }
        }
        match x.kind() {
            "for_range_loop" => {
                if x.child_by_field_name("body").is_some_and(|b| b.id() == from.id()) {
                    if let Some(found) = declares(x, name, source) {
                        return Some(found);
                    }
                }
            }
            "for_statement" | "if_statement" | "switch_statement" | "while_statement" | "condition_clause" => {
                let mut c = x.walk();
                let children: Vec<Node> = x.named_children(&mut c).filter(|k| k.end_byte() <= from.start_byte()).collect();
                // `if (T n; …)`, `if (auto n = f())`: the declarations of the condition
                let children = children.into_iter().flat_map(|k| {
                    let mut c = k.walk();
                    if k.kind() == "condition_clause" { k.named_children(&mut c).collect::<Vec<_>>() } else { vec![k] }
                });
                for k in children.collect::<Vec<_>>().into_iter().rev() {
                    if k.kind() == "declaration" || k.kind() == "init_statement" {
                        let decl = if k.kind() == "init_statement" { k.named_child(0).unwrap_or(k) } else { k };
                        if let Some(found) = declares(decl, name, source) {
                            return Some(found);
                        }
                    }
                }
            }
            "lambda_expression" => return None,
            _ => {}
        }
        from = x;
        p = x.parent();
    }
    let list = function_declarator(function).and_then(|d| d.child_by_field_name("parameters"))?;
    let mut c = list.walk();
    let found = list.named_children(&mut c).find_map(|param| declares(param, name, source));
    found
}
/// The written type `t` compacted (`lib :: Box < Item >` → `lib::Box<Item>`), `const`/`volatile` and a leading `::`
/// dropped.
fn compact_type(t: Node, source: &[u8]) -> String {
    // R2-CPP-01, R2-CPP-03: a name the block around it declares (`using X = T;`, `typedef T X;`, `using ns::X;`, a local class)
    if t.kind() == "type_identifier" {
        if let Some(found) = block_type(t, source) {
            return found.unwrap_or_else(|| "?".to_owned());
        }
    }
    let written = text(t, source);
    let mut out = String::new();
    let mut last: Option<char> = None;
    for token in written.split_whitespace() {
        if matches!(token, "const" | "volatile" | "typename" | "struct" | "class") {
            continue;
        }
        let joins = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if last.is_some_and(joins) && token.chars().next().is_some_and(joins) {
            out.push(' ');
        }
        out.push_str(token);
        last = token.chars().last();
    }
    out.trim_start_matches("::").to_owned()
}
/// The type argument of a written `std::unique_ptr<T>`/`std::shared_ptr<T>`/`std::make_unique<T>`/
/// `std::make_shared<T>`.
fn smart_inner(written: &str, smart: &[&str]) -> Option<String> {
    let written = written.trim_start_matches("::");
    smart.iter().find_map(|s| {
        let rest = written.strip_prefix(s)?.trim_start();
        let inner = rest.strip_prefix('<')?;
        let inner = inner.rsplit_once('>')?.0;
        let inner = inner.trim().trim_start_matches("const ").trim();
        (!inner.is_empty() && !inner.contains(',')).then(|| inner.to_owned())
    })
}
fn class_like(written: &str) -> bool {
    !written.is_empty()
        && written.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && written.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'<' | b'>' | b',' | b' ' | b'*'))
}
/// the receiver evidence of a declaration (see [`CallEvidence::receiver_type`]).
fn receiver_evidence(
    decl: (Node, usize, bool, Option<Node>),
    source: &[u8],
    template_params: &HashSet<String>,
) -> String {
    let (ty, pointers, _reference, value) = decl;
    if pointers > 1 {
        return "?".to_owned();
    }
    let written = compact_type(ty, source);
    if written == "auto" || ty.kind() == "placeholder_type_specifier" {
        let Some(value) = value else { return "?".to_owned() };
        return match value.kind() {
            "new_expression" => value
                .child_by_field_name("type")
                .map(|t| compact_type(t, source))
                .filter(|t| class_like(t))
                .map_or("?".to_owned(), |t| format!("ptr|{t}")),
            "compound_literal_expression" => value
                .child_by_field_name("type")
                .map(|t| compact_type(t, source))
                .filter(|t| class_like(t))
                .map_or("?".to_owned(), |t| format!("val|{t}")),
            "call_expression" => {
                let Some(f) = value.child_by_field_name("function") else { return "?".to_owned() };
                let callee = compact_type(f, source);
                if let Some(inner) = smart_inner(&callee, &["std::make_unique", "std::make_shared"]) {
                    return if class_like(&inner) { format!("ptr|{inner}") } else { "?".to_owned() };
                }
                match (f.kind(), argument_count(value)) {
                    ("identifier" | "qualified_identifier", Some(n)) if class_like(&callee) && !callee.contains('<') => {
                        format!("call|{callee}|{n}")
                    }
                    _ => "?".to_owned(),
                }
            }
            _ => "?".to_owned(),
        };
    }
    if let Some(inner) = smart_inner(&written, &["std::unique_ptr", "std::shared_ptr"]) {
        return if pointers == 0 && class_like(&inner) { format!("ptr|{inner}") } else { "?".to_owned() };
    }
    let first = written.split("::").next().unwrap_or(&written);
    let first = first.split('<').next().unwrap_or(first);
    if template_params.contains(first) {
        return format!("dep|{written}");
    }
    if !matches!(ty.kind(), "type_identifier" | "qualified_identifier" | "template_type") || !class_like(&written) {
        return "?".to_owned();
    }
    format!("{}|{written}", if pointers == 1 { "ptr" } else { "val" })
}
/// The names of the template parameters around `n` (`Us` of `template <Color Us>`, never `Color`).
fn template_parameters(n: Node, source: &[u8]) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut p = n.parent();
    while let Some(x) = p {
        if x.kind() == "template_declaration" {
            if let Some(list) = x.child_by_field_name("parameters") {
                let mut c = list.walk();
                for param in list.named_children(&mut c).filter(|p| p.kind() != "comment") {
                    match template_parameter_name(param, source) {
                        Some(name) => { names.insert(name); }
                        // (a form not read: every name in it)
                        None => identifiers(param, source, &mut names),
                    }
                }
            }
        }
        p = x.parent();
    }
    names
}
/// the function definition around the call `n` (None inside a lambda).
fn enclosing_definition(n: Node) -> Option<Node> {
    let mut p = n.parent();
    while let Some(x) = p {
        match x.kind() {
            "function_definition" => return Some(x),
            "lambda_expression" => return None,
            _ => {}
        }
        p = x.parent();
    }
    None
}
/// a receiver `x` (also `(*x)`) declared in the caller: (name, through `->`,
/// receiver evidence).
fn typed_receiver(function: Node, call: Node, source: &[u8]) -> Option<(String, bool, String, &'static str)> {
    if function.kind() != "field_expression"
        || function.child_by_field_name("field").is_none_or(|f| f.kind() != "field_identifier")
    {
        return None;
    }
    let arrow = function.child_by_field_name("operator").is_some_and(|o| o.utf8_text(source) == Ok("->"));
    let argument = function.child_by_field_name("argument")?;
    let (receiver, arrow) = match dereferenced(argument, source) {
        Some(inner) if !arrow => (inner, true),
        Some(_) => return None,
        None => (argument, arrow),
    };
    if receiver.kind() != "identifier" {
        return None;
    }
    let name = text(receiver, source);
    let definition = enclosing_definition(call)?;
    let decl = local_declaration(&name, call, definition, source)?;
    let params = template_parameters(definition, source);
    let evidence = receiver_evidence(decl, source, &params);
    let cv = if decl.0.kind() == "placeholder_type_specifier" || (arrow && decl.1 == 0) {
        "unknown"
    } else {
        object_cv(decl.0, source, false)
    };
    Some((name, arrow, evidence, cv))
}
/// the type of each argument of the call `n` (see
/// [`CallEvidence::argument_types`]).
fn argument_types(call: Node, source: &[u8]) -> Option<Vec<String>> {
    let list = call.child_by_field_name("arguments")?;
    if list.kind() != "argument_list" || list.has_error() {
        return None;
    }
    let definition = enclosing_definition(call);
    let mut c = list.walk();
    let arguments: Vec<Node> = list.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
    if arguments.is_empty() {
        return None;
    }
    let types = arguments
        .into_iter()
        .map(|a| match a.kind() {
            "number_literal" => literal_type(&text(a, source)).to_owned(),
            "string_literal" | "concatenated_string" | "raw_string_literal" => receiver_expr::text_type(&text(a, source)).to_owned(),
            // `"x"sv`, `"x"s`
            "user_defined_literal" => match text(a, source).rsplit('"').next() {
                Some("sv") => "std::string_view".to_owned(),
                Some("s") => "std::string".to_owned(),
                _ => "?".to_owned(),
            },
            "char_literal" => receiver_expr::character_type(&text(a, source)).to_owned(),
            "true" | "false" => "bool".to_owned(),
            "null" | "nullptr" => "std::nullptr_t".to_owned(),
            "this" => "this*".to_owned(),
            "identifier" => {
                let name = text(a, source);
                match definition.and_then(|d| local_declaration(&name, call, d, source)) {
                    Some((ty, pointers, _, _)) => {
                        let written = compact_type(ty, source);
                        if written == "auto" || ty.kind() == "placeholder_type_specifier" || declares_array(ty) {
                            "?".to_owned()
                        } else {
                            format!("{written}{}", "*".repeat(pointers))
                        }
                    }
                    None => format!("field:{name}"),
                }
            }
            _ => "?".to_owned(),
        })
        .collect();
    Some(types)
}
/// the class scopes of an in-class method definition; None for a method of a local
/// class, of a friend declaration or under an anonymous namespace.
fn class_scope(n: Node, source: &[u8]) -> Option<ClassScope> {
    let mut members = HashSet::new();
    let mut unproven = None;
    let mut namespaces: Vec<String> = Vec::new();
    let mut bodies = Vec::new();
    let mut classes = 0usize;
    let mut parent = n.parent();
    while let Some(p) = parent {
        match p.kind() {
            "function_definition" | "lambda_expression" | "friend_declaration" => return None,
            "class_specifier" | "struct_specifier" | "union_specifier" => {
                classes += 1;
                if let Some(name) = p.child_by_field_name("name") {
                    members.insert(text(name, source));
                }
                let mut c = p.walk();
                if p.children(&mut c).any(|x| x.kind() == "base_class_clause") {
                    unproven = Some("inherited_member_unproven");
                }
                match p.child_by_field_name("body") {
                    Some(body) => {
                        bodies.push((body.start_byte(), body.end_byte()));
                        if class_body_uncertain(body, source) {
                            unproven = unproven.or(Some("class_scope_unproven"));
                        }
                        class_members(body, source, &mut members, &mut unproven);
                    }
                    None => unproven = unproven.or(Some("class_scope_unproven")),
                }
            }
            "template_declaration" => {
                if let Some(parameters) = p.child_by_field_name("parameters") {
                    identifiers(parameters, source, &mut members);
                }
            }
            "namespace_definition" => match p.child_by_field_name("name") {
                Some(name) => namespaces.push(text(name, source)),
                None => return None,
            },
            "ERROR" => unproven = unproven.or(Some("class_scope_unproven")),
            _ => {}
        }
        parent = p.parent();
    }
    if classes == 0 {
        return None;
    }
    namespaces.reverse();
    Some(ClassScope { namespace: namespaces.join("::"), members, unproven, bodies })
}
/// the conditions that select a preprocessor branch, from the `#if` of its group to the
/// branch itself: (normalized condition, taken), e.g. `#else` of `#if A` / `#elif B` is
/// [(A, false), (B, false)].
pub(crate) type BranchKey = Vec<(String, bool)>;
pub(crate) struct CallEvidence {
    pub caller_index: usize,
    pub start_byte: usize,
    pub callee: String,
    pub binding: Option<String>,
    pub reason: Option<&'static str>,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    /// condition chains of every preprocessor branch around the call.
    pub branches: Vec<BranchKey>,
    /// the named namespaces around the call (`a::b`)
    pub namespace: String,
    /// the number of arguments (None with a pack expansion)
    pub arguments: Option<usize>,
    /// the arguments before the first pack (`f(a, rest...)`: 1)
    pub before_pack: Option<usize>,
    /// for `f->m(…)`, `f.m(…)`, `this->f->m(…)` and `this->m(…)` in a function
    /// whose only open reason is the member access: the receiver (`f`, or `this`) and whether it is called through
    /// `->`
    pub receiver: Option<(String, bool)>,
    /// the type of a receiver declared in the caller (`ptr|T`, `val|T`,
    /// `call|f|n`, `dep|T`, `?`)
    pub receiver_type: Option<String>,
    pub receiver_cv: Option<&'static str>,
    pub receiver_hint: Option<String>,
    /// the type of each argument (`int`, `this*`, `field:<n>`, `?`, …)
    pub argument_types: Option<Vec<String>>,
    /// the call stands in a lambda body
    pub in_lambda: bool,
    /// the receiver expression of a member call (see [`receiver_expr`]) and whether the
    /// member is reached through `->`
    pub receiver_expr: Option<(serde_json::Value, bool)>,
    /// the expression tree of each argument (null when unknown) of a call with a receiver
    /// expression
    pub argument_exprs: Option<Vec<serde_json::Value>>,
    /// the member a call with a receiver expression names (also a member template)
    pub receiver_member: Option<String>,
    /// for `a::f(…)`, the namespace a block-scope alias `namespace a = …;` names, as written
    pub block_alias: Option<String>,
    /// the callee is a type declared in a block of the caller: the type it stands for
    pub block_type: Option<String>,
    /// `using n::name;` in a block of the caller: what the callee names
    pub block_using: Option<String>,
    /// see [`argument_values`]
    pub argument_values: Option<String>,
    /// see [`dependent_argument`]
    pub dependent: bool,
    /// in an operand the compiler checks and does not run
    pub unevaluated: bool,
    /// what a qualified callee names when its first name is a type of the block (`using Reader = lib::Reader<T>;`)
    pub block_callee: Option<String>,
    /// the call is in a template: its receiver and arguments with the parameters as written, and the branches of
    /// `if constexpr` around it
    pub instance: Option<serde_json::Value>,
    /// the line of the member's name when a call chain spans lines (`s.f()\n  .g()`)
    pub name_line: Option<usize>,
}
/// The node is inside a parse error of its statement.
fn in_error(n: Node) -> bool {
    let mut p = n.parent();
    while let Some(x) = p {
        if x.is_error() {
            return true;
        }
        if x.kind().ends_with("_statement") || matches!(x.kind(), "function_definition" | "declaration" | "field_initializer_list") {
            return false;
        }
        p = x.parent();
    }
    false
}
/// for each argument of a call, `l` when it is a name, a field, an element or a `*p` (an lvalue), `r`
/// when it is a literal, a `std::move(…)` or a new value `T{…}`, `?` otherwise.
/// an argument of the call has a type that depends on a template: it names a parameter of the template,
/// a parameter written with one or with `auto`, or a variable deduced from such a value.
fn dependent_argument(call: Node, source: &[u8]) -> bool {
    let Some(arguments) = call.child_by_field_name("arguments") else { return false };
    let mut names = template_parameters(call, source);
    let mut around = Vec::new();
    let mut p = call.parent();
    while let Some(x) = p {
        around.push(x);
        p = x.parent();
    }
    fn mentions(n: Node, source: &[u8], names: &HashSet<String>) -> bool {
        if matches!(n.kind(), "identifier" | "type_identifier" | "namespace_identifier") && names.contains(&text(n, source)) {
            return true;
        }
        let mut c = n.walk();
        let found = n.named_children(&mut c).any(|k| mentions(k, source, names));
        found
    }
    let automatic = |t: Node| t.kind() == "placeholder_type_specifier" || text(t, source).split_whitespace().any(|w| w == "auto");
    // outermost first: a parameter, then the variables written before the call
    let mut child = None::<Node>;
    for x in around.iter().rev() {
        match x.kind() {
            "function_definition" | "lambda_expression" => {
                let list = if x.kind() == "lambda_expression" {
                    x.child_by_field_name("declarator").and_then(|d| d.child_by_field_name("parameters"))
                } else {
                    function_declarator(*x).and_then(|d| d.child_by_field_name("parameters"))
                };
                if let Some(list) = list {
                    let mut c = list.walk();
                    for p in list.named_children(&mut c) {
                        let dependent = p.child_by_field_name("type").is_some_and(|t| automatic(t) || mentions(t, source, &names));
                        if let Some(name) = p.child_by_field_name("declarator").filter(|_| dependent).and_then(|d| declared_name(d, source)) {
                            names.insert(name);
                        }
                    }
                }
            }
            "compound_statement" if !names.is_empty() => {
                let mut c = x.walk();
                for k in x.named_children(&mut c).take_while(|k| k.end_byte() <= call.start_byte()).filter(|k| k.kind() == "declaration") {
                    if !k.child_by_field_name("type").is_some_and(automatic) && !k.child_by_field_name("type").is_some_and(|t| mentions(t, source, &names)) {
                        continue;
                    }
                    let mut c = k.walk();
                    for d in k.children_by_field_name("declarator", &mut c).collect::<Vec<_>>() {
                        if d.child_by_field_name("value").is_none_or(|v| mentions(v, source, &names)) {
                            names.extend(declared_name(d.child_by_field_name("declarator").unwrap_or(d), source));
                        }
                    }
                }
            }
            "for_range_loop" if x.child_by_field_name("type").is_some_and(automatic) && x.child_by_field_name("right").is_some_and(|r| mentions(r, source, &names)) => {
                names.extend(x.child_by_field_name("declarator").and_then(|d| declared_name(d, source)));
            }
            _ => {}
        }
        child = Some(*x);
    }
    let _ = child;
    !names.is_empty() && mentions(arguments, source, &names)
}

fn argument_values(call: Node, source: &[u8]) -> Option<String> {
    let list = call.child_by_field_name("arguments").filter(|l| l.kind() == "argument_list" && !l.has_error())?;
    let mut c = list.walk();
    let out: String = list.named_children(&mut c).filter(|x| x.kind() != "comment").map(|a| match a.kind() {
        "identifier" | "field_expression" | "subscript_expression" | "qualified_identifier" => 'l',
        "pointer_expression" if a.child(0).is_some_and(|o| o.kind() == "*") => 'l',
        "number_literal" | "string_literal" | "raw_string_literal" | "concatenated_string" | "user_defined_literal" | "char_literal" | "true" | "false" | "null"
        | "compound_literal_expression" | "lambda_expression" | "binary_expression" | "initializer_list" => 'r',
        "call_expression" if a.child_by_field_name("function").is_some_and(|f| text(f, source) == "std::move") => 'r',
        _ => '?',
    }).collect();
    (!out.is_empty()).then_some(out)
}
fn text(n: Node, source: &[u8]) -> String {
    n.utf8_text(source).unwrap_or("").to_owned()
}
fn declared_name(n: Node, source: &[u8]) -> Option<String> {
    if let Some(d) = n.child_by_field_name("declarator") {
        return declared_name(d, source);
    }
    match n.kind() {
        "identifier" | "field_identifier" | "type_identifier" | "qualified_identifier" => {
            Some(text(n, source))
        }
        "parenthesized_declarator"
        | "function_declarator"
        | "pointer_declarator"
        | "reference_declarator"
        | "array_declarator" => {
            let mut c = n.walk();
            let name = n
                .named_children(&mut c)
                .find_map(|child| declared_name(child, source));
            name
        }
        _ => None,
    }
}
fn declaration_names(n: Node, source: &[u8], names: &mut HashSet<String>) {
    if matches!(
        n.kind(),
        "declaration"
            | "parameter_declaration"
            | "optional_parameter_declaration"
            | "init_declarator"
            | "type_definition"
            | "for_range_loop"
    ) {
        let mut c = n.walk();
        for d in n.children_by_field_name("declarator", &mut c) {
            if let Some(name) = declared_name(d, source) {
                names.insert(name);
            }
        }
    }
    // `auto [a, b] = …` declares its names
    if n.kind() == "structured_binding_declarator" {
        let mut c = n.walk();
        names.extend(n.named_children(&mut c).filter(|x| x.kind() == "identifier").map(|x| text(x, source)));
    }
    if matches!(
        n.kind(),
        "alias_declaration"
            | "class_specifier"
            | "struct_specifier"
            | "union_specifier"
            | "enum_specifier"
    ) {
        if let Some(name) = n.child_by_field_name("name") {
            names.insert(text(name, source));
        }
    }
}
/// a lambda with an `auto` parameter (a generic lambda: a template).
fn is_generic_lambda(lambda: Node, source: &[u8]) -> bool {
    let Some(declarator) = lambda.child_by_field_name("declarator") else { return false };
    let Some(parameters) = declarator.child_by_field_name("parameters") else { return false };
    let mut c = parameters.walk();
    let generic = parameters.named_children(&mut c).any(|p| {
        p.child_by_field_name("type").is_some_and(|t| t.kind() == "placeholder_type_specifier" || text(t, source).contains("auto"))
    });
    generic || lambda.child_by_field_name("template_parameters").is_some() || text(lambda, source).starts_with("[]<")
}
/// the names a lambda's init-captures declare (`[x = f()]`, `[&r = v]`).
fn init_captures(lambda: Node, source: &[u8], names: &mut HashSet<String>) {
    let Some(captures) = lambda.child_by_field_name("captures") else { return };
    let mut c = captures.walk();
    for capture in captures.named_children(&mut c) {
        let written = text(capture, source);
        if let Some((left, _)) = written.split_once('=') {
            let name: String = left.trim().trim_start_matches(['&', '.']).trim().to_owned();
            if !name.is_empty() {
                names.insert(name);
            }
        }
    }
}
/// the line of a `Q_OBJECT` / `Q_GADGET` written alone on a line of the class body (moc's
/// expansion declares the static member `tr` there).
pub(crate) fn qt_meta_line(class: Node, source: &[u8], blanked: &[crate::macro_scope::BlankedMacro]) -> Option<usize> {
    // blanked before the parse (`Q_OBJECT` then an access label)
    if let Some(form) = blanked.iter().find(|m| {
        matches!(m.name.as_str(), "Q_OBJECT" | "Q_GADGET") && class.start_byte() <= m.start && m.start < class.end_byte()
    }) {
        return Some(form.line(source));
    }
    let body = class.child_by_field_name("body")?;
    let text = body.utf8_text(source).ok()?;
    let first = body.start_position().row + 1;
    text.lines().enumerate().find_map(|(i, line)| {
        matches!(line.trim().trim_end_matches(';').trim_end(), "Q_OBJECT" | "Q_GADGET").then_some(first + i)
    })
}
fn locals(n: Node, source: &[u8], names: &mut HashSet<String>) {
    declaration_names(n, source, names);
    let mut c = n.walk();
    for child in n.named_children(&mut c) {
        locals(child, source, names);
    }
}
impl FunctionEvidence {
    pub fn new(n: Node, source: &[u8], method: bool) -> Self {
        let mut definition_reason = method.then_some("class_context");
        if !method && n.child_by_field_name("type").is_none() {
            definition_reason = Some("macro_or_constructor_context");
        }
        if n.child_by_field_name("body").is_none() {
            definition_reason = Some("declaration_only");
        }
        if n.child_by_field_name("declarator")
            .is_none_or(|d| d.has_error())
        {
            definition_reason = Some("parse_error");
        }
        let before_scopes = definition_reason;
        let (mut templates, mut in_class, mut friend) = (0usize, false, false);
        let mut anonymous_namespace = false;
        let mut parent = n.parent();
        while let Some(p) = parent {
            if p.kind() == "friend_declaration" {
                definition_reason = Some("friend_context");
                friend = true;
            }
            if p.kind() == "template_declaration" {
                definition_reason = Some("template_context");
                templates += 1;
            }
            if matches!(p.kind(), "class_specifier" | "struct_specifier" | "union_specifier") {
                in_class = true;
            }
            // a free function of an
            // anonymous namespace is a same-file target like those of the enclosing namespace (implicit
            // using-directive, [namespace.unnamed]); members of its classes stay `class_context`
            if p.kind() == "namespace_definition" && p.child_by_field_name("name").is_none() {
                anonymous_namespace = true;
                if method {
                    definition_reason = Some("anonymous_namespace");
                }
            }
            parent = p.parent();
        }
        fn annotated_header(node: Node) -> bool {
            if node.kind() == "compound_statement" {
                return false;
            }
            if node.kind() == "macro_annotation" {
                return true;
            }
            let mut cursor = node.walk();
            let found = node.named_children(&mut cursor).any(annotated_header);
            found
        }
        // a specifier macro of a member or a
        // template (`FMT_CONSTEXPR`, `FMT_INLINE`) keeps its class/template context, so the class bindings hold
        if annotated_header(n) && !matches!(definition_reason, Some("class_context" | "template_context")) {
            definition_reason = Some("macro_modifier");
        }
        fn conditional_header(node: Node) -> bool {
            if node.kind() == "compound_statement" {
                return false;
            }
            if node.kind() == "preproc_initializer_directive" {
                return true;
            }
            let mut cursor = node.walk();
            let found = node.named_children(&mut cursor).any(conditional_header);
            found
        }
        if conditional_header(n) {
            definition_reason = Some("conditional_header");
        }
        let own_template = n.parent().is_some_and(|p| {
            p.kind() == "template_declaration"
                && p.child_by_field_name("parameters").is_some_and(|l| l.named_child_count() > 0)
        });
        let template_target = n.kind() == "function_definition"
            && !method
            && before_scopes.is_none()
            && own_template
            && templates == 1
            && !in_class
            && !friend
            && definition_reason == Some("template_context");
        let mut names = HashSet::new();
        // (`TEST(ElideMiddle, Short) { ElideMiddle(x); }`: the words of the macro are no parameters)
        match n.child_by_field_name("body").filter(|_| test_body(n, source)) {
            Some(body) => locals(body, source, &mut names),
            None => locals(n, source, &mut names),
        }
        // an in-class method definition (class or class template) is a caller
        let class_scope = (method
            && n.kind() == "function_definition"
            && !friend
            && matches!(definition_reason, Some("class_context" | "template_context")))
        .then(|| class_scope(n, source))
        .flatten();
        Self {
            start_byte: n.start_byte(),
            end_byte: n.end_byte(),
            source_kind: n.kind().to_owned(),
            definition_reason,
            anonymous_namespace,
            // an error inside a body whose braces close it does not move the function
            body_uncertain: n.has_error() && !n.child_by_field_name("body").is_some_and(|body| {
                let mut c = n.walk();
                let clean = n.children(&mut c).all(|x| x.id() == body.id() || !(x.has_error() || x.is_error() || x.is_missing()));
                clean && codegraph_parser_api::cfamily_attributes::body_ends_at_its_brace(body, source)
            }),
            partial: n.has_error(),
            locals: names,
            branch: conditional_branch(n, source),
            branches: branch_keys(n, source),
            template_target,
            class_scope,
            parameter_signature: parameter_signature(n, source),
            special_definition: special_definition(n, source),
            template_signature: template_signature(n, source),
            template_types: template_types(n, source),
            template_parameters: template_parameters_written(if n.parent().is_some_and(|p| p.kind() == "friend_declaration") { n.parent().unwrap_or(n) } else { n }, source),
            member_constraints: Vec::new(),
            returns_call_of: receiver_expr::returns_call_of(n, source),
            parameter_calls: receiver_expr::calls_of_parameters(n, source).map(|v| v.to_string()),
            constructor: definition_reason == Some("macro_or_constructor_context") && constructor_name(n, source),
            plain_name: plain_name(n),
            test_body: definition_reason == Some("macro_or_constructor_context") && test_body(n, source),
            return_exprs: receiver_expr::return_expressions(n, source).map(|v| v.to_string()),
            default_arguments: default_arguments(n),
            macro_header: n.has_error()
                && n.child_by_field_name("body").is_some_and(|b| !b.has_error())
                && only_convention_macros(n, n.child_by_field_name("body").map(|b| b.id())),
        }
    }
}
fn is_branch(kind: &str) -> bool {
    matches!(kind, "preproc_if" | "preproc_ifdef" | "preproc_elif" | "preproc_elifdef" | "preproc_else")
}
/// The selecting condition of an `#if`/`#ifdef`/`#elif` node: normalized text and whether the
/// branch is taken when it holds (`#ifndef X` is `defined(X)` not taken).
fn condition(p: Node, source: &[u8]) -> (String, bool) {
    let normalized = |t: String| t.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(c) = p.child_by_field_name("condition") {
        return (normalized(text(c, source)), true);
    }
    let name = p.child_by_field_name("name").map(|n| text(n, source)).unwrap_or_default();
    let directive = p.child(0).map(|d| text(d, source)).unwrap_or_default();
    (format!("defined({name})"), !directive.contains("ndef"))
}
/// The condition chain of the branch node `p` (see [`BranchKey`]).
fn branch_key(p: Node, source: &[u8]) -> BranchKey {
    // the group's previous members: walk up while the node is the alternative of its parent
    let mut previous = Vec::new();
    let mut child = p;
    while let Some(parent) = child.parent() {
        let is_alternative = parent.child_by_field_name("alternative").is_some_and(|a| a.id() == child.id());
        if !is_alternative || !is_branch(parent.kind()) {
            break;
        }
        let (c, taken) = condition(parent, source);
        previous.push((c, !taken));
        child = parent;
    }
    previous.reverse();
    if p.kind() != "preproc_else" {
        previous.push(condition(p, source));
    }
    previous
}
/// The branch node directly holding `n` and the rest of its ancestors, innermost first: `n` is in
/// a branch node's own part (not in its alternative).
fn branches(n: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut child = n;
    let mut parent = n.parent();
    while let Some(p) = parent {
        if is_branch(p.kind()) && p.child_by_field_name("alternative").is_none_or(|a| a.id() != child.id()) {
            out.push(p);
        }
        child = p;
        parent = p.parent();
    }
    out
}
/// the innermost preprocessor branch around `n`:
/// its byte range (a `#else`, or the part of an `#if`/`#ifdef`/`#elif` before its alternative)
/// and its condition chain.
fn conditional_branch(n: Node, source: &[u8]) -> Option<(usize, usize, BranchKey)> {
    let p = *branches(n).first()?;
    let end = if p.kind() == "preproc_else" {
        p.end_byte()
    } else {
        p.child_by_field_name("alternative").map_or(p.end_byte(), |a| a.start_byte())
    };
    Some((p.start_byte(), end, branch_key(p, source)))
}
/// the conditions a declaration exists under, the include guard of its file aside, as JSON; empty without any.
pub(crate) fn conditions(n: Node, source: &[u8]) -> String {
    let guard = |(text, taken): &(String, bool)| !*taken && text.strip_prefix("defined(").and_then(|t| t.strip_suffix(')')).is_some_and(|name| {
        let define = format!("#define {name}");
        source.windows(define.len() + 1).any(|w| &w[..define.len()] == define.as_bytes() && matches!(w[define.len()], b'\n' | b'\r' | b' '))
            || source.ends_with(define.as_bytes())
    });
    let keys: Vec<BranchKey> = branch_keys(n, source).into_iter().map(|key| key.into_iter().filter(|c| !guard(c)).collect::<BranchKey>()).filter(|key| !key.is_empty()).collect();
    if keys.is_empty() { String::new() } else { serde_json::json!(keys).to_string() }
}
fn branch_keys(n: Node, source: &[u8]) -> Vec<BranchKey> {
    branches(n).into_iter().map(|p| branch_key(p, source)).collect()
}
/// the text of a name without its template argument lists (`detail::f<Char, N<2>>` -> `detail::f`);
/// None when the angle brackets are unbalanced (`operator<`).
pub(crate) fn without_template_arguments(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    let mut depth = 0usize;
    for c in name.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.checked_sub(1)?,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    (depth == 0).then_some(out)
}

pub(crate) fn named_binding(n: Node, source: &[u8]) -> Option<String> {
    match n.kind() {
        // `f<T>(…)` is a call of `f`, the `name` field of the template_function
        "template_function" => named_binding(n.child_by_field_name("name")?, source),
        "identifier" | "qualified_identifier" => {
            let name = text(n, source).split_whitespace().collect::<String>();
            // `ns::f<T>` (the qualified name of a template_function) binds `ns::f`; template
            // arguments of a scope (`A<int>::f`) keep the site unbound
            let name = if n.kind() == "qualified_identifier" && name.contains('<') {
                let first = name.find('<')?;
                let plain = without_template_arguments(&name)?;
                (name.ends_with('>') && plain == name[..first]).then_some(plain)?
            } else {
                name
            };
            (!name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':'))
            .then_some(name)
        }
        "parenthesized_expression" => named_binding(n.named_child(0)?, source),
        _ => None,
    }
}
impl Evidence {
    /// what a template declares without a body.
    /// (apart from [`Self::scan`], which goes down a file of a million levels: what it keeps on the stack counts as many times)
    #[inline(never)]
    fn scan_template(&mut self, n: Node, source: &[u8], scope: &str) {
        let mut c = n.walk();
        for d in n.named_children(&mut c) {
            if matches!(d.kind(), "class_specifier" | "struct_specifier") && d.child_by_field_name("body").is_none() {
                let parameters = template_parameters_written(d, source);
                if let Some(name) = d.child_by_field_name("name").filter(|n| n.kind() == "type_identifier" && parameters.iter().any(|p| p.split('|').nth(2).is_some_and(|d| !d.is_empty()))) {
                    let whole = if scope.is_empty() { text(name, source) } else { format!("{scope}::{}", text(name, source)) };
                    self.forward_templates.push(std::iter::once(whole).chain(parameters).collect::<Vec<_>>().join("\u{1f}"));
                }
            }
            if let Some((name, parameters, result)) = deduction_guide(d, source) {
                let whole = if scope.is_empty() { name } else { format!("{scope}::{name}") };
                self.deduction_guides.push(serde_json::json!([whole, template_parameters_written(d, source), parameters, result]).to_string());
            }
        }
    }

    pub fn scan(&mut self, n: Node, source: &[u8], scope: &str, in_function: bool) {
        let mut namespace = scope.to_owned();
        if n.kind() == "namespace_definition" {
            if let Some(name) = n.child_by_field_name("name") {
                let name = text(name, source);
                namespace = if scope.is_empty() {
                    name
                } else {
                    format!("{scope}::{name}")
                };
                let mut prefix = String::new();
                for part in namespace.split("::") {
                    if !prefix.is_empty() {
                        prefix.push_str("::");
                    }
                    prefix.push_str(part);
                    self.namespaces.insert(prefix.clone());
                }
            }
        }
        if matches!(n.kind(), "class_specifier" | "struct_specifier") {
            if let Some(name) = n.child_by_field_name("name") {
                let name = text(name, source);
                namespace = if scope.is_empty() {
                    name
                } else {
                    format!("{scope}::{name}")
                };
            }
        }
        if n.kind() == "template_declaration" && !in_function {
            self.scan_template(n, source, scope);
        }
        if matches!(n.kind(), "preproc_def" | "preproc_function_def") {
            if let Some(name) = n.child_by_field_name("name") {
                self.macros.insert(text(name, source));
            }
        }
        // a variable declared at namespace scope (`inline constexpr std::string_view kX = …;`)
        if n.kind() == "declaration" && !in_function && n.parent().is_some_and(|p| {
            p.kind() == "translation_unit" || (p.kind() == "declaration_list" && p.parent().is_some_and(|q| q.kind() == "namespace_definition"))
        }) {
            if let Some(ty) = n.child_by_field_name("type") {
                let written = compact_type(ty, source);
                let mut c = n.walk();
                let declarators: Vec<Node> = n.children_by_field_name("declarator", &mut c).collect();
                for d in declarators {
                    if let Some((id, pointers, _, _)) = declarator_shape(d) {
                        if written != "auto" && ty.kind() != "placeholder_type_specifier" {
                            self.namespace_variables.push((namespace.clone(), text(id, source), format!("{written}{}", "*".repeat(pointers))));
                        }
                    }
                }
            }
        }
        // a `using` blocks the lookup in its scope only
        if matches!(n.kind(), "using_declaration" | "namespace_alias_definition") || labeled_using(n, source) {
            let scope = match access_label(n, source) {
                Some((start, end)) => UsingScope::Range(start, end),
                None => using_scope(n, source),
            };
            // a file- or namespace-scope using holds in the including files
            if n.kind() == "using_declaration" {
                match &scope {
                    UsingScope::Namespace(_, namespace) => {
                        self.exported_usings.push((namespace.clone(), using_name(n, source), n.start_position().row + 1))
                    }
                    UsingScope::File => {
                        self.exported_usings.push((String::new(), using_name(n, source), n.start_position().row + 1))
                    }
                    UsingScope::Range(..) => {}
                }
                // the declared name as written, for the server's lookup through it
                if let (UsingScope::Namespace(_, namespace), Some(written)) = (&scope, using_declared_name(n, source)) {
                    self.using_declarations.push((namespace.clone(), written, n.start_position().row + 1));
                }
            }
            // the alias and its target, for the server's qualified lookup through it
            if n.kind() == "namespace_alias_definition" {
                let target = match &scope {
                    UsingScope::Namespace(_, namespace) => Some(namespace.clone()),
                    UsingScope::File => Some(String::new()),
                    UsingScope::Range(..) => None,
                };
                if let (Some(at), Some((alias, written))) = (target, alias_definition(n, source)) {
                    self.namespace_aliases.push((at, alias, written, n.start_position().row + 1));
                }
            }
            // a namespace alias names a namespace, never a function: it blocks no call; a
            // using-declaration blocks the lookup of the name it introduces only
            if n.kind() != "namespace_alias_definition" {
                let name = if n.kind() == "using_declaration" { using_name(n, source) } else { "*".to_owned() };
                // the namespace a namespace-scope directive nominates
                let nominated = match &scope {
                    UsingScope::Namespace(_, namespace) if n.kind() == "using_declaration" => nominated_namespace(n, source)
                        .inspect(|written| self.using_directives.push((namespace.clone(), written.clone(), n.start_position().row + 1))),
                    _ => None,
                };
                let declared = n.kind() == "using_declaration"
                    && matches!(scope, UsingScope::Namespace(..))
                    && nominated.is_none()
                    && using_declared_name(n, source).is_some();
                self.using_written.push((n.kind() == "using_declaration").then(|| using_text(n, source)).flatten().unwrap_or_default());
                self.using_names.push(name);
                self.using_nominated.push(nominated);
                self.using_declared.push(declared);
                self.usings.push(scope);
            }
        }
        if !in_function && n.kind() == "declaration" {
            let mut names = HashSet::new();
            declaration_names(n, source, &mut names);
            for name in names {
                self.declarations
                    .insert(if namespace.is_empty() || name.starts_with("::") {
                        name.trim_start_matches("::").to_owned()
                    } else {
                        format!("{namespace}::{name}")
                    });
            }
        }
        let in_function = in_function || n.kind() == "function_definition";
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            self.scan(child, source, &namespace, in_function);
        }
    }
    /// the constructor calls written without the name of a function: `T x(…)`, `T x{…}`, `T x;`,
    /// `T{…}`, `std::make_unique<T>(…)` and the initializers of a constructor (`: Base(…), member(…)`).
    pub fn record_construction(&mut self, n: Node, source: &[u8], caller_index: usize) {
        let class_type = |t: Node| -> Option<String> {
            // the type inside `T const`, never `auto`, a built-in type or one of the standard library
            if !matches!(t.kind(), "type_identifier" | "qualified_identifier" | "template_type") {
                return None;
            }
            let written = compact_type(t, source);
            let dependent = template_parameters(n, source).contains(written.split(['<', ':']).next().unwrap_or(""));
            (!written.starts_with("std::") && !dependent).then_some(written)
        };
        // (what is constructed, whether it is written as a mem-initializer, the arguments)
        let mut found: Vec<(String, bool, Option<Node>, Node)> = Vec::new();
        match n.kind() {
            "declaration" => {
                let Some(written) = n.child_by_field_name("type").and_then(class_type) else { return };
                let mut c = n.walk();
                if n.children(&mut c).any(|x| x.kind() == "storage_class_specifier" && text(x, source) == "extern") {
                    return;
                }
                let mut c = n.walk();
                for d in n.children_by_field_name("declarator", &mut c) {
                    match d.kind() {
                        "identifier" => found.push((written.clone(), false, None, d)),
                        "init_declarator" if d.child_by_field_name("declarator").is_some_and(|x| x.kind() == "identifier") => {
                            if let Some(value) = d.child_by_field_name("value").filter(|v| matches!(v.kind(), "argument_list" | "initializer_list")) {
                                found.push((written.clone(), false, Some(value), d));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "compound_literal_expression" => {
                if let (Some(written), Some(value)) = (n.child_by_field_name("type").and_then(class_type), n.child_by_field_name("value")) {
                    found.push((written, false, Some(value), n));
                }
            }
            "field_initializer" => {
                let mut c = n.walk();
                let parts: Vec<Node> = n.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
                if let [name, list] = parts[..] {
                    if matches!(list.kind(), "argument_list" | "initializer_list") {
                        found.push((compact_type(name, source), true, Some(list), n));
                    }
                }
            }
            "call_expression" => {
                if let Some(written) = receiver_expr::made_type(n, source).and_then(class_type) {
                    found.push((written, false, n.child_by_field_name("arguments"), n));
                }
            }
            _ => {}
        }
        for (written, initializer, list, at) in found {
            let arguments = match list {
                Some(list) => match receiver_expr::list_expressions(list, at, source) {
                    Some(arguments) => arguments,
                    None => continue,
                },
                None => Vec::new(),
            };
            self.constructions.push(serde_json::json!({
                "caller": caller_index, "callee": written, "initializer": initializer, "braces": list.is_some_and(|l| l.kind() == "initializer_list"),
                "line": at.start_position().row + 1, "column": at.start_position().column,
                "endLine": at.end_position().row + 1, "endColumn": at.end_position().column,
                "arguments": arguments.len(), "argumentExprs": arguments,
            }));
        }
    }
    pub fn record(&mut self, n: Node, source: &[u8], caller_index: usize) {
        let function = n.child_by_field_name("function");
        let binding = function.and_then(|f| named_binding(f, source));
        let owner = &self.functions[caller_index];
        let mut reason = owner.definition_reason;
        // a definition whose only errors are calling-convention macros of its
        // header (`void WINAPI C::m(…) {…}`, body clean) reads as a clean definition
        if owner.macro_header && reason == Some("parse_error") {
            reason = None;
        }
        if (owner.body_uncertain && !owner.macro_header) || n.has_error() || in_error(n) {
            reason = Some("parse_error");
        }
        // `new T(…)` names the constructed type, resolved by the common type-flow pass
        let constructed = (n.kind() == "new_expression")
            .then(|| n.child_by_field_name("type"))
            .flatten()
            .map(|t| t.child_by_field_name("name").filter(|_| t.kind() == "template_type").unwrap_or(t));
        if constructed.is_some() {
            reason = Some("constructor_expression");
        } else if binding.is_none() {
            reason = Some("indirect_expression");
        }
        // `LIVE_TEST(postgres) { ns::f(); }`: the body of a function a macro declares is looked up from its
        // namespace; only an unqualified name may be a member the macro brings
        if reason == Some("macro_or_constructor_context") && !owner.constructor && owner.plain_name && binding.as_deref().is_some_and(|b| b.contains("::")) {
            reason = None;
        }
        // the lookup of a free name goes on from the class of the test to its namespace
        if reason == Some("macro_or_constructor_context") && owner.test_body && binding.as_deref().is_some_and(|b| !b.contains("::") && !TEST_MEMBERS.contains(&b))
            && source.get(owner.start_byte..).is_some_and(|s| s.starts_with(b"TEST(") || s.starts_with(b"GTEST_TEST(") || s.starts_with(b"TEST ("))
        {
            reason = None;
        }
        if let Some(name) = &binding {
            let first = name.split("::").next().unwrap_or(name);
            // before `::` only a namespace or a type is looked up, never a variable
            // (`auto server = server::Server::start();`)
            if !name.starts_with("::") && owner.locals.contains(first) && (!name.contains("::") || local_type(n, first, source)) {
                reason = Some("shadowed_binding");
            }
        }
        // a named call in a lambda body looks its name up as the enclosing function does
        let mut lambda = false;
        let mut generic_lambda = false;
        let mut captures: HashSet<String> = HashSet::new();
        let mut parent = n.parent();
        while let Some(p) = parent {
            if p.kind() == "lambda_expression" {
                lambda = true;
                generic_lambda |= is_generic_lambda(p, source);
                init_captures(p, source, &mut captures);
                parent = p.parent();
                continue;
            }
            if p.kind() == "function_definition" {
                if p.start_byte() != owner.start_byte {
                    reason = Some("nested_owner");
                } else {
                    let in_body = p.child_by_field_name("body").is_some_and(|body| {
                        body.start_byte() <= n.start_byte() && n.end_byte() <= body.end_byte()
                    });
                    let mut cursor = p.walk();
                    let in_initializer = p.named_children(&mut cursor).any(|child| {
                        child.kind() == "field_initializer_list"
                            && child.start_byte() <= n.start_byte()
                            && n.end_byte() <= child.end_byte()
                    });
                    // (what `noexcept`, `requires` and the result after `->` name is looked up as in the body)
                    if !in_body && !in_initializer && (owner.body_uncertain || !checked_header(n, p)) {
                        reason = Some(if owner.body_uncertain {
                            "parse_error"
                        } else {
                            "deferred_header"
                        });
                    }
                }
                break;
            }
            parent = p.parent();
        }
        // in a lambda only a free or qualified name keeps the enclosing function's lookup; a
        // receiver, a name an init-capture declares, an unqualified name in a generic lambda (argument-dependent
        // lookup at instantiation), a name some declaration of the function may shadow (decided by the common pass,
        // which sees the scopes) or a site the function's own context leaves open stays `deferred_body`
        if lambda {
            let keep = binding.as_deref().is_some_and(|b| {
                let first = b.trim_start_matches("::").split("::").next().unwrap_or(b);
                !captures.contains(first)
            }) && (matches!(reason, None | Some("class_context" | "anonymous_namespace" | "template_context"))
                // (a qualified name in a lambda of a constructor)
                || reason == Some("macro_or_constructor_context") && owner.constructor && binding.as_deref().is_some_and(|b| b.contains("::")));
            if !keep {
                reason = Some("deferred_body");
            } else if generic_lambda && binding.as_deref().is_some_and(|b| !b.contains("::")) {
                // the server decides it when no other scope can add a function of that name
                reason = Some("generic_lambda");
            }
        }
        if matches!(
            owner.source_kind.as_str(),
            "field_initializer" | "field_recovery"
        ) {
            reason = Some("deferred_field_initializer");
        }
        if owner.source_kind == "enum_initializer" {
            reason = Some("deferred_enum_initializer");
        }
        if owner.source_kind == "conditional_body" {
            reason = Some("conditional_body");
        }
        // only the member access keeps the site open (no template, friend, macro or
        // parse context of the caller, not in a lambda or nested function)
        let clean = !n.has_error()
            && if owner.body_uncertain {
                owner.macro_header && matches!(owner.definition_reason, None | Some("class_context" | "anonymous_namespace" | "parse_error"))
            } else {
                matches!(owner.definition_reason, None | Some("class_context" | "anonymous_namespace"))
            };
        // a receiver declared in the caller (also a free function or a template)
        // the body of a constructor is as clean as that of any member function
        let clean_typed = !n.has_error()
            && if (owner.constructor || owner.test_body) && !owner.body_uncertain {
                true
            } else if owner.body_uncertain {
                owner.macro_header
                    && matches!(owner.definition_reason, None | Some("class_context" | "anonymous_namespace" | "parse_error" | "template_context"))
            } else {
                matches!(owner.definition_reason, None | Some("class_context" | "anonymous_namespace" | "template_context"))
            };
        let typed = (reason == Some("indirect_expression") && owner.source_kind == "function_definition" && clean_typed)
            .then(|| function.and_then(|f| typed_receiver(f, n, source)))
            .flatten();
        // A lexical declaration in an uncertain macro body can guide search,
        // never the binding pass. Keep this out of receiver/receiverType.
        let receiver_hint = (!clean_typed && !n.has_error() && reason == Some("indirect_expression")
            && owner.source_kind == "function_definition")
            .then(|| function.and_then(|f| typed_receiver(f, n, source)))
            .flatten().map(|(_, _, ty, _)| ty).filter(|ty| ty.starts_with("val|") || ty.starts_with("ptr|"));
        let receiver_type = typed.as_ref().map(|(_, _, t, _)| t.clone());
        let receiver_cv = typed.as_ref().map(|(_, _, _, cv)| *cv);
        let receiver = match &typed {
            Some((name, arrow, _, _)) => Some((name.clone(), *arrow)),
            None => (reason == Some("indirect_expression") && owner.source_kind == "function_definition" && clean)
                .then(|| function.and_then(|f| member_receiver(f, source, &owner.locals)))
                .flatten(),
        };
        // the argument types of a member call candidate (a receiver, or an unqualified name)
        let unqualified = function.is_some_and(|f| f.kind() == "identifier");
        let argument_types = (receiver.is_some() || unqualified).then(|| argument_types(n, source)).flatten();
        // in a lambda a name not declared in its body may be a parameter or a capture, never
        // proven a member: unknown
        let argument_types = if lambda {
            argument_types.map(|types| types.into_iter().map(|t| if t.starts_with("field:") { "?".to_owned() } else { t }).collect())
        } else {
            argument_types
        };
        // the receiver expression of a member call the
        // crate leaves open for its receiver (also in a lambda), in a clean function definition
        let receiver_expr = (matches!(reason, Some("indirect_expression" | "deferred_body"))
            && owner.source_kind == "function_definition"
            && clean_typed)
            .then(|| function.and_then(|f| receiver_expr::receiver_expression(f, n, source)))
            .flatten();
        let block_alias = binding
            .as_deref()
            .and_then(|b| b.split_once("::"))
            .filter(|(first, _)| !first.is_empty())
            .and_then(|(first, _)| receiver_expr::block_alias(first, n, source));
        let receiver_member = receiver_expr.as_ref().and_then(|_| function.and_then(|f| receiver_expr::member_name(f, source)));
        // also of a free call left open, for the choice among overloads
        // (`f<A>(…)`)
        let free_call = function.is_some_and(|f| matches!(f.kind(), "identifier" | "qualified_identifier" | "template_function"))
            && owner.source_kind == "function_definition"
            && clean_typed
            && (argument_count(n).is_some_and(|count| count > 0) || arguments_before_pack(n).is_some());
        let argument_exprs = (receiver_expr.is_some() || free_call)
            .then(|| receiver_expr::argument_expressions(n, source))
            .flatten();
        let block_callee = function.filter(|f| f.kind() == "qualified_identifier" && block_alias.is_none()).and_then(|f| {
            let written = text(f, source);
            Some(receiver_expr::aliased(&written, f, source)).filter(|t| *t != written)
        });
        // what the call is read with in an instance of the template around it
        let instance = (owner.source_kind == "function_definition" && !n.has_error() && in_template(n, source)).then(|| {
            receiver_expr::for_instances(|| {
                let mut found = serde_json::Map::new();
                if let Some((tree, arrow)) = function.and_then(|f| receiver_expr::receiver_expression(f, n, source)) {
                    found.insert("receiverExpr".to_owned(), tree);
                    found.insert("receiverExprArrow".to_owned(), arrow.into());
                    if let Some(member) = function.and_then(|f| receiver_expr::member_name(f, source)) {
                        found.insert("receiverMember".to_owned(), member.into());
                    }
                }
                if let Some(args) = receiver_expr::argument_expressions(n, source) {
                    found.insert("argumentExprs".to_owned(), args.into());
                }
                let branches = constexpr_branches(n, source);
                if !branches.is_empty() {
                    found.insert("constexpr".to_owned(), branches.into());
                }
                serde_json::Value::Object(found)
            })
        });
        let name_line = function
            .filter(|f| f.kind() == "field_expression")
            .and_then(|f| f.child_by_field_name("field"))
            .map(|field| field.start_position().row + 1)
            .filter(|line| *line != n.start_position().row + 1);
        self.calls.push(CallEvidence {
            caller_index,
            start_byte: n.start_byte(),
            callee: function.or(constructed).map(|f| text(f, source)).unwrap_or_default(),
            binding,
            reason,
            line: n.start_position().row + 1,
            column: n.start_position().column,
            end_line: n.end_position().row + 1,
            end_column: n.end_position().column,
            branches: branch_keys(n, source),
            namespace: lexical_namespace(n, source),
            arguments: argument_count(n),
            before_pack: arguments_before_pack(n),
            receiver,
            receiver_type,
            receiver_cv,
            receiver_hint,
            argument_types,
            in_lambda: lambda,
            receiver_expr,
            argument_exprs,
            receiver_member,
            block_alias,
            argument_values: argument_values(n, source),
            dependent: dependent_argument(n, source),
            unevaluated: self.unevaluated > 0,
            block_callee,
            instance,
            block_type: function.filter(|f| f.kind() == "identifier").and_then(|f| receiver_expr::block_type(&text(f, source), f, source)),
            block_using: function.filter(|f| f.kind() == "identifier").and_then(|f| receiver_expr::block_using(&text(f, source), f, source)),
            name_line,
        });
    }
}

/// `View(T&...) -> View<T...>;`: the name, the types of the parameters (with their defaults) and the result.
fn deduction_guide(n: Node, source: &[u8]) -> Option<(String, Vec<String>, String)> {
    if !matches!(n.kind(), "declaration" | "function_definition") || n.child_by_field_name("type").is_some() || n.child_by_field_name("body").is_some() {
        return None;
    }
    let written = text(n, source).split_whitespace().collect::<Vec<_>>().join(" ");
    let written = written.trim_end_matches(';').trim();
    let (head, result) = written.rsplit_once("->")?;
    let (name, list) = head.trim().trim_start_matches("explicit ").split_once('(')?;
    let (name, result) = (name.trim(), result.trim());
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') || result.split('<').next().map(str::trim) != Some(name) {
        return None;
    }
    let declarator = function_declarator(n)?;
    let _ = list;
    let mut c = declarator.child_by_field_name("parameters")?.walk();
    let parameters = declarator.child_by_field_name("parameters")?.named_children(&mut c).filter(|p| p.kind() != "comment").map(|p| {
        // (without the name, and `=` when it has a default)
        let mut shown = parameter_type(p, source);
        if p.kind() == "optional_parameter_declaration" {
            shown.push('=');
        }
        shown
    }).collect();
    Some((name.to_owned(), parameters, result.to_owned()))
}

/// the types a suite of typed tests runs with, as the macros of GoogleTest name them: `suite|types`.
pub(crate) fn typed_suites(source: &str) -> Vec<String> {
    // (the macro, the place of the suite and of the types among its arguments)
    const MACROS: [(&str, usize, usize); 4] = [("TYPED_TEST_SUITE", 0, 1), ("TYPED_TEST_CASE", 0, 1), ("INSTANTIATE_TYPED_TEST_SUITE_P", 1, 2), ("INSTANTIATE_TYPED_TEST_CASE_P", 1, 2)];
    let mut out = Vec::new();
    if !source.contains("TYPED_TEST") {
        return out;
    }
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        let from = at + line.len() - line.trim_start().len();
        at += line.len();
        let Some((name, suite, types)) = MACROS.iter().find(|(name, ..)| source[from..].strip_prefix(name).is_some_and(|rest| rest.starts_with(['(', ' ']))) else { continue };
        let Some(open) = source[from + name.len()..].find('(').map(|i| from + name.len() + i) else { continue };
        let (mut depth, mut args, mut current) = (0i32, Vec::new(), String::new());
        for c in source[open..].chars().take(4000) {
            match c {
                '(' | '<' | '{' => { depth += 1; if depth > 1 { current.push(c) } }
                ')' | '>' | '}' => { depth -= 1; if depth == 0 { break } current.push(c) }
                ',' if depth == 1 => args.push(std::mem::take(&mut current)),
                _ => current.push(c),
            }
        }
        args.push(current);
        let written = |i: usize| args.get(i).map(|a| a.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|a| !a.is_empty() && !a.contains('|'));
        if let (Some(suite), Some(types)) = (written(*suite), written(*types)) {
            out.push(format!("{suite}|{types}"));
        }
    }
    out
}

/// The type of a parameter as written, without its name.
fn parameter_type(p: Node, source: &[u8]) -> String {
    let whole = text(p, source);
    let name = p.child_by_field_name("declarator").and_then(|d| declared_identifier(d));
    let end = p.child_by_field_name("default_value").map_or(whole.len(), |d| whole.find('=').unwrap_or(d.start_byte() - p.start_byte()));
    let shown = match name {
        Some(name) => {
            let (from, to) = (name.start_byte() - p.start_byte(), name.end_byte() - p.start_byte());
            format!("{}{}", &whole[..from], whole.get(to..end.max(to)).unwrap_or(""))
        }
        None => whole[..end].to_owned(),
    };
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The name the body of a test for several types is parsed with (`TEMPLATE_TEST_CASE("size", "[a]", int, char) { … }`).
pub(crate) const TYPED_CASE: &str = "typed_case_";

/// The call is in the body of a template: a header around it, or a parameter `auto` of its function.
fn in_template(n: Node, source: &[u8]) -> bool {
    let mut p = n.parent();
    while let Some(x) = p {
        if x.kind() == "template_declaration" {
            return true;
        }
        if x.kind() == "function_definition" {
            // (a test written once for several types)
            if function_declarator(x).and_then(|d| d.child_by_field_name("declarator")).is_some_and(|name| matches!(text(name, source).as_str(), "TYPED_TEST" | "TYPED_TEST_P") || text(name, source).rsplit("::").next().is_some_and(|leaf| leaf.starts_with(TYPED_CASE))) {
                return true;
            }
            if let Some(list) = function_declarator(x).and_then(|d| d.child_by_field_name("parameters")) {
                let mut c = list.walk();
                let found = list.named_children(&mut c).any(|p| p.child_by_field_name("type").is_some_and(|t| t.kind() == "placeholder_type_specifier" && !text(t, source).contains("decltype")));
                if found {
                    return true;
                }
            }
        }
        p = x.parent();
    }
    false
}

/// the conditions of the `if constexpr` around `n` in its function, and whether each holds where `n` is.
fn constexpr_branches(n: Node, source: &[u8]) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let (mut from, mut p) = (n, n.parent());
    while let Some(x) = p.filter(|x| x.kind() != "function_definition") {
        if x.kind() == "if_statement" && from.start_byte() > x.start_byte() {
            let mut c = x.walk();
            let fixed = x.children(&mut c).any(|k| k.kind() == "constexpr");
            let condition = x.child_by_field_name("condition").filter(|c| c.id() != from.id());
            if let (true, Some(condition)) = (fixed, condition) {
                let holds = x.child_by_field_name("consequence").is_some_and(|c| c.id() == from.id());
                let written = text(condition, source).trim().strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
                out.push(serde_json::json!([written, holds]));
            }
        }
        from = x;
        p = x.parent();
    }
    out
}

/// The call is in the `noexcept`, in the `requires` or in the result after `->` of the header of `function`.
fn checked_header(call: Node, function: Node) -> bool {
    let mut at = call.parent();
    while let Some(x) = at.filter(|x| x.id() != function.id()) {
        if matches!(x.kind(), "noexcept" | "requires_clause" | "trailing_return_type") {
            return true;
        }
        if matches!(x.kind(), "parameter_list" | "template_parameter_list") && x.parent().is_none_or(|p| p.kind() != "requires_expression") {
            return false;
        }
        at = x.parent();
    }
    false
}

/// What the server reads of a call: where it is, what it names, its receiver and its arguments.
fn site_json(ir: &codegraph_parser_api::CodeIR, evidence: &Evidence, site: &CallEvidence, reason: &'static str, id: &str) -> serde_json::Value {
    // a lambda call the lookup leaves open keeps `deferred_body` (the common pass
    // decides it as before); the lookup's reason goes along for the server's resolvers
    let lambda_reason = site.in_lambda.then_some(reason);
    let shown = if site.in_lambda { "deferred_body" } else { reason };
    let mut open = serde_json::json!({"callee":site.callee,"line":site.line,
        "column":site.column,"endLine":site.end_line,"endColumn":site.end_column,
        "callSiteId":id,"isDirect":site.binding.is_some()&&site.reason.is_none(),"reason":shown});
    if let Some(original) = lambda_reason {
        open["lambdaReason"] = serde_json::json!(original);
    }
    // what the server needs to bind
    // a member call (argument count, receiver)
    if let Some(count) = site.arguments {
        open["arguments"] = serde_json::json!(count);
    }
    if let Some(count) = site.before_pack {
        open["argumentsBeforePack"] = serde_json::json!(count);
    }
    if let Some((receiver, arrow)) = &site.receiver {
        open["receiver"] = serde_json::json!(receiver);
        open["receiverArrow"] = serde_json::json!(arrow);
    }
    if let Some(hint) = &site.receiver_hint {
        open["receiverHint"] = serde_json::json!(hint);
        open["memberReason"] = serde_json::json!("unproven_body");
    }
    if let Some(cv) = site.receiver_cv {
        open["receiverCv"] = serde_json::json!(cv);
    }
    // blocked by namespace-scope using-directives only
    if reason == "using_lookup"
        && evidence.directives_only(site, lookup_namespace(ir, site, method_lookup(evidence, site).ok().flatten()))
    {
        open["usingDirectivesOnly"] = serde_json::json!(true);
    }
    if let Some(kind) = evidence.using_scopes(site, lookup_namespace(ir, site, method_lookup(evidence, site).ok().flatten())) {
        open["usingScopes"] = serde_json::json!(kind);
        if kind == "other" {
            open["usingWritten"] = serde_json::json!(evidence.using_ranges(site));
        }
    }
    if let Some(t) = &site.receiver_type {
        open["receiverType"] = serde_json::json!(t);
    }
    if let Some(types) = &site.argument_types {
        open["argumentTypes"] = serde_json::json!(types);
    }
    if let Some(line) = site.name_line {
        open["nameLine"] = serde_json::json!(line);
    }
    if site.dependent {
        open["dependent"] = serde_json::json!(true);
    }
    if let Some(values) = &site.argument_values {
        open["argumentValues"] = serde_json::json!(values);
    }
    if let Some(target) = &site.block_type {
        open["blockType"] = serde_json::json!(target);
    } else if let Some(target) = site.block_using.as_ref().filter(|t| !t.starts_with("std::")) {
        open["blockUsing"] = serde_json::json!(target);
    }
    if let Some(target) = &site.block_alias {
        open["blockAlias"] = serde_json::json!(target);
    }
    if let Some((tree, arrow)) = &site.receiver_expr {
        open["receiverExpr"] = tree.clone();
        open["receiverExprArrow"] = serde_json::json!(arrow);
        if let Some(member) = &site.receiver_member {
            open["receiverMember"] = serde_json::json!(member);
        }
    }
    if let Some(args) = &site.argument_exprs {
        open["argumentExprs"] = serde_json::json!(args);
    }
    if let Some(target) = &site.block_callee {
        open["blockCallee"] = serde_json::json!(target);
    }
    if let Some(instance) = &site.instance {
        open["instance"] = instance.clone();
    }
    open
}

pub(crate) fn map_calls(
    ir: &codegraph_parser_api::CodeIR,
    graph: &mut codegraph::CodeGraph,
    path: &std::path::Path,
    function_ids: &[codegraph::NodeId],
    evidence: &Evidence,
) -> Result<(), codegraph_parser_api::ParserError> {
    use codegraph::{EdgeType, PropertyMap};
    use codegraph_parser_api::ParserError;
    use std::collections::HashMap;
    let mut definitions: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, f) in ir.functions.iter().enumerate() {
        if f.parent_class.is_none() {
            definitions.entry(&f.name).or_default().push(i);
        }
    }
    let mut unresolved = vec![Vec::<serde_json::Value>::new(); ir.functions.len()];
    for site in &evidence.calls {
        let Some(&caller_id) = function_ids.get(site.caller_index) else {
            continue;
        };
        let caller = &ir.functions[site.caller_index];
        let id = format!(
            "{}:{}:{}:{}:{}:{}",
            path.display(),
            caller.name,
            site.line,
            site.column,
            site.end_line,
            site.end_column
        );
        let target = resolve(ir, evidence, &definitions, site);
        match target {
            Ok(index)=>{
                let mut props=PropertyMap::new().with("resolver","cpp_local_v1").with("resolved_by","cpp_local_v1")
                    .with("resolver_evidence_version",1i64).with("resolution_status","resolved_static")
                    .with("binding",site.binding.clone().unwrap_or_default()).with("is_direct",true)
                    .with("call_site_id",id.clone()).with("call_site_line",site.line as i64)
                    .with("call_site_column",site.column as i64).with("call_site_end_line",site.end_line as i64)
                    .with("call_site_end_column",site.end_column as i64);
                // a server demotion keeps a lambda call `deferred_body`
                if site.in_lambda {
                    props = props.with("cpp_in_lambda", true);
                }
                // a conversion that another overload, declared in a header, may not need
                if ir.functions[index].parent_class.is_none() && !evidence.functions[index].template_target && converts(site, &evidence.functions[index]) {
                    props = props.with("cpp_site", serde_json::json!({
                        "arguments": site.arguments, "argumentTypes": site.argument_types, "argumentExprs": site.argument_exprs, "argumentValues": site.argument_values,
                    }).to_string());
                }
                // the call of a template, or in one: the server reads it again for each instance
                let of_template = |i: usize| evidence.functions[i].definition_reason == Some("template_context") || !evidence.functions[i].template_parameters.is_empty();
                if site.instance.is_some() || of_template(index) {
                    props = props.with("cpp_call", site_json(ir, evidence, site, "resolved", &id).to_string());
                }
                // the server re-checks the uniqueness in the repository
                if evidence.functions[index].template_target {
                    props = props.with("template_target", true);
                }
                // where the lookup starts, for the usings of included headers
                if let Some(namespace) =
                    lookup_namespace(ir, site, method_lookup(evidence, site).ok().flatten()).filter(|n| !n.is_empty())
                {
                    props = props.with("lookup_namespace", namespace.to_owned());
                }
                // the caller is an in-class method
                if is_method_caller(evidence, site) {
                    props = props.with("method_caller", true);
                    // the macro forms blanked in the enclosing class bodies,
                    // checked by the server
                    if let Some(class) = &evidence.functions[site.caller_index].class_scope {
                        for (key, kind) in [
                            ("class_parameter_macros", crate::macro_scope::MacroKind::Parameter),
                            ("class_specifier_macros", crate::macro_scope::MacroKind::Specifier),
                        ] {
                            let names: std::collections::BTreeSet<String> = evidence
                                .class_macros
                                .iter()
                                .filter(|m| m.kind == kind && class.bodies.iter().any(|(s, e)| *s <= m.start && m.start < *e))
                                .map(|m| m.name.clone())
                                .collect();
                            if !names.is_empty() {
                                props = props.with(key, names.into_iter().collect::<Vec<_>>());
                            }
                        }
                    }
                }
                graph.add_edge(caller_id,function_ids[index],EdgeType::Calls,props).map_err(|e|ParserError::GraphError(e.to_string()))?;
            }
            Err(reason)=>{
                let open = site_json(ir, evidence, site, reason, &id);
                unresolved[site.caller_index].push(open)
            }
        }
    }
    // the constructions of each function, decided by the server, which sees the classes of the
    // other files; apart from the open calls, since most are of types from outside the repository
    let mut constructions: HashMap<usize, Vec<serde_json::Value>> = HashMap::new();
    for construction in &evidence.constructions {
        let Some(index) = construction["caller"].as_u64().map(|i| i as usize).filter(|i| *i < ir.functions.len()) else { continue };
        let mut site = construction.clone();
        site["callSiteId"] = format!("{}:{}:{}:{}:{}:{}", path.display(), ir.functions[index].name,
            construction["line"], construction["column"], construction["endLine"], construction["endColumn"]).into();
        site.as_object_mut().map(|fields| fields.remove("caller"));
        constructions.entry(index).or_default().push(site);
    }
    let mut unevaluated: HashMap<usize, Vec<String>> = HashMap::new();
    for site in evidence.calls.iter().filter(|s| s.unevaluated) {
        unevaluated.entry(site.caller_index).or_default().push(format!("{}:{}", site.line, site.column));
    }
    for (i, sites) in unresolved.into_iter().enumerate() {
        let id = function_ids[i];
        let node = graph
            .get_node(id)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
        let names: Vec<String> = sites
            .iter()
            .filter_map(|s| s["callee"].as_str().map(str::to_owned))
            .collect();
        let properties = node
            .properties
            .clone()
            .with("unresolved_count", sites.len() as i64)
            .with("unresolved_calls", names)
            .with(
                "unresolved_call_sites",
                serde_json::to_string(&sites).unwrap_or_default(),
            );
        let properties = match constructions.remove(&i) {
            Some(found) => properties.with("cpp_constructions", serde_json::to_string(&found).unwrap_or_default()),
            None => properties,
        };
        let properties = match unevaluated.remove(&i) {
            Some(all) => properties.with("cpp_unevaluated_sites", all),
            None => properties,
        };
        graph
            .update_node_properties(id, properties)
            .map_err(|e| ParserError::GraphError(e.to_string()))?;
    }
    Ok(())
}
/// Whether an argument whose type is written there (`path(p)`, `"x"`, `T{}`) is of another type than the parameter.
fn converts(site: &CallEvidence, target: &FunctionEvidence) -> bool {
    let (Some(args), Some(signature)) = (&site.argument_exprs, &target.parameter_signature) else { return false };
    let plain = |t: &str| -> String {
        let t = t.replace("const ", "").replace(['&', ' '], "");
        t.trim_start_matches("::").trim_start_matches("std::").to_owned()
    };
    let Some(list) = signature.strip_prefix('(').and_then(|s| s.rfind(')').map(|end| &s[..end])) else { return false };
    let (mut depth, mut from, mut params) = (0i32, 0usize, Vec::new());
    for (i, c) in list.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                params.push(&list[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    params.push(&list[from..]);
    args.iter().zip(params).any(|(arg, param)| {
        let written = arg["t"].as_str().filter(|_| arg["k"] == "type" && arg["ptr"] == 0 && arg.get("w").is_none());
        // (a number converts in ways this does not say)
        written.is_some_and(|t| {
            let (t, param) = (plain(t), plain(param));
            let class = |t: &str| t.contains("::") || t.ends_with('*') || t.starts_with("string") || t.starts_with(|c: char| c.is_ascii_uppercase());
            class(&t) && t != param && t.rsplit("::").next() != param.rsplit("::").next()
        })
    })
}
/// Ok(Some(scopes)) when the site of an in-class method continues its lookup outside
/// the classes, Ok(None) for a site without reason, Err(reason) otherwise.
fn method_lookup<'e>(evidence: &'e Evidence, site: &CallEvidence) -> Result<Option<&'e ClassScope>, &'static str> {
    let Some(reason) = site.reason else { return Ok(None) };
    let owner = &evidence.functions[site.caller_index];
    let (Some(class), Some(binding), "class_context" | "template_context") =
        (&owner.class_scope, site.binding.as_deref(), reason)
    else {
        return Err(reason);
    };
    if binding.contains("::") {
        return Err(reason);
    }
    if let Some(unproven) = class.unproven {
        return Err(unproven);
    }
    if class.members.contains(binding) {
        return Err(reason);
    }
    Ok(Some(class))
}
impl Evidence {
    /// a `using` of the file whose scope holds the site (`lookup`: the namespace where the
    /// caller's lookup starts, the prefix of its qualified name or the namespace around its classes).
    fn using_blocks(&self, site: &CallEvidence, lookup: Option<&str>) -> bool {
        let leaf = site.binding.as_deref().map(|b| b.rsplit("::").next().unwrap_or(b)).unwrap_or("");
        self.usings.iter().zip(&self.using_names).filter(|(_, name)| *name == "*" || name.as_str() == leaf).any(|(using, _)| match using {
            UsingScope::File => true,
            UsingScope::Range(start, end) => *start <= site.start_byte && site.start_byte < *end,
            UsingScope::Namespace(start, namespace) => {
                site.start_byte > *start
                    && (within(&site.namespace, namespace) || lookup.is_some_and(|l| within(l, namespace)))
            }
        })
    }
    /// every `using` blocking the site is a namespace-scope using-directive whose nominated
    /// namespace is known: the server may finish the lookup through the namespaces they nominate.
    fn directives_only(&self, site: &CallEvidence, lookup: Option<&str>) -> bool {
        let leaf = site.binding.as_deref().map(|b| b.rsplit("::").next().unwrap_or(b)).unwrap_or("");
        let mut blocking = self.usings.iter().zip(&self.using_names).zip(&self.using_nominated)
            .filter(|((_, name), _)| *name == "*" || name.as_str() == leaf)
            .filter(|((using, _), _)| match using {
                UsingScope::File => true,
                UsingScope::Range(start, end) => *start <= site.start_byte && site.start_byte < *end,
                UsingScope::Namespace(start, namespace) => {
                    site.start_byte > *start
                        && (within(&site.namespace, namespace) || lookup.is_some_and(|l| within(l, namespace)))
                }
            })
            .peekable();
        blocking.peek().is_some() && blocking.all(|((using, _), nominated)| matches!(using, UsingScope::Namespace(..)) && nominated.is_some())
    }
    /// CPP-16: what the block- and class-scope usings that hold the site name.
    fn using_ranges(&self, site: &CallEvidence) -> Vec<String> {
        self.usings.iter().zip(&self.using_written)
            .filter(|(using, written)| !written.is_empty() && match using {
                UsingScope::File => true,
                UsingScope::Range(start, end) => *start <= site.start_byte && site.start_byte < *end,
                UsingScope::Namespace(..) => false,
            })
            .map(|(_, written)| written.clone()).collect()
    }
    /// the kind of the `using`s blocking the site: None when none applies, `namespace`
    /// when every one is a namespace-scope directive with its nominated namespace or a namespace-scope using-declaration
    /// with its declared name (the server may finish the lookup through them), `other` otherwise (block or class scope,
    /// unread).
    fn using_scopes(&self, site: &CallEvidence, lookup: Option<&str>) -> Option<&'static str> {
        let leaf = site.binding.as_deref().map(|b| b.rsplit("::").next().unwrap_or(b)).unwrap_or("");
        let mut any = false;
        for (((using, name), nominated), declared) in
            self.usings.iter().zip(&self.using_names).zip(&self.using_nominated).zip(&self.using_declared)
        {
            if !(name == "*" || name.as_str() == leaf) {
                continue;
            }
            let applies = match using {
                UsingScope::File => true,
                UsingScope::Range(start, end) => *start <= site.start_byte && site.start_byte < *end,
                UsingScope::Namespace(start, namespace) => {
                    site.start_byte > *start
                        && (within(&site.namespace, namespace) || lookup.is_some_and(|l| within(l, namespace)))
                }
            };
            if !applies {
                continue;
            }
            any = true;
            if !matches!(using, UsingScope::Namespace(..)) || (nominated.is_none() && !declared) {
                return Some("other");
            }
        }
        any.then_some("namespace")
    }
    /// a `using` that applies to the site still blocks a lookup that found its target in
    /// namespace `target` (`""`: global): one of block, class or file scope, or of a namespace that is `target` or nested
    /// in it ([namespace.udir]/2: the names of a directive appear at most in its own namespace; an outer one is hidden
    /// by the target's declaration).
    fn using_blocks_target(&self, site: &CallEvidence, lookup: Option<&str>, target: &str) -> bool {
        let leaf = site.binding.as_deref().map(|b| b.rsplit("::").next().unwrap_or(b)).unwrap_or("");
        self.usings.iter().zip(&self.using_names).filter(|(_, name)| *name == "*" || name.as_str() == leaf).any(|(using, _)| match using {
            UsingScope::File => true,
            UsingScope::Range(start, end) => *start <= site.start_byte && site.start_byte < *end,
            UsingScope::Namespace(start, namespace) => {
                site.start_byte > *start
                    && (within(&site.namespace, namespace) || lookup.is_some_and(|l| within(l, namespace)))
                    && within(namespace, target)
            }
        })
    }
}
/// The namespace where the unqualified lookup of the site starts: the one enclosing the classes of an in-class method
/// else the prefix of the caller's qualified name; None for the global namespace.
fn lookup_namespace<'a>(
    ir: &'a codegraph_parser_api::CodeIR,
    site: &CallEvidence,
    class_scope: Option<&'a ClassScope>,
) -> Option<&'a str> {
    match class_scope {
        Some(class) => (!class.namespace.is_empty()).then_some(class.namespace.as_str()),
        None => ir.functions[site.caller_index].name.rsplit_once("::").map(|(prefix, _)| prefix),
    }
}
pub(crate) fn is_method_caller(evidence: &Evidence, site: &CallEvidence) -> bool {
    matches!(method_lookup(evidence, site), Ok(Some(_)))
}
/// a bodyless function declaration (a template prototype), neither `= default` nor
/// `= delete`.
fn is_redeclaration(ir: &codegraph_parser_api::CodeIR, evidence: &Evidence, i: usize) -> bool {
    ir.functions[i].body_prefix.is_none()
        && evidence.functions[i].special_definition.is_none()
        && evidence.functions[i].source_kind == "declaration"
}
/// two functions declare the same entity by their signature: both templates with the
/// same template signature, or neither a template and the same parameter signature.
fn same_signature(evidence: &Evidence, i: usize, j: usize) -> bool {
    let (a, b) = (&evidence.functions[i], &evidence.functions[j]);
    match (&a.template_signature, &b.template_signature) {
        (Some(x), Some(y)) => x == y,
        (None, None) => a.parameter_signature.is_some() && a.parameter_signature == b.parameter_signature,
        _ => false,
    }
}
fn resolve(
    ir: &codegraph_parser_api::CodeIR,
    evidence: &Evidence,
    definitions: &std::collections::HashMap<&str, Vec<usize>>,
    site: &CallEvidence,
) -> Result<usize, &'static str> {
    // an in-class method calls an unqualified name the class scopes are
    // proven not to declare: the lookup continues in the namespace enclosing the classes
    let class_scope = method_lookup(evidence, site)?;
    let binding = site.binding.as_deref().ok_or("indirect_expression")?;
    let leaf = binding.rsplit("::").next().unwrap_or(binding);
    if evidence.macros.contains(leaf) {
        return Err("macro_binding");
    }
    // `n::f` with `n` a namespace alias of the file: the server follows the aliases
    if let Some((first, _)) = binding.split_once("::") {
        if !first.is_empty() && evidence.namespace_aliases.iter().any(|(at, alias, ..)| alias == first && within(&site.namespace, at)) {
            return Err("missing_definition");
        }
    }
    let scope = lookup_namespace(ir, site, class_scope);
    // only a `using` whose scope holds the site blocks it;
    // and only one that is not outside the namespace where the lookup finds the target
    if !binding.contains("::") && evidence.using_blocks(site, scope) {
        return match lookup(ir, evidence, definitions, site, binding, scope) {
            Ok((i, key)) if !evidence.using_blocks_target(site, scope, key.rsplit_once("::").map_or("", |(ns, _)| ns)) => {
                Ok(i)
            }
            _ => Err("using_lookup"),
        };
    }
    lookup(ir, evidence, definitions, site, binding, scope).map(|(i, _)| i)
}
/// The unqualified or qualified lookup of a site's binding from `scope`: the function found and the key it was found
/// under.
/// The number of parameters of a `(int,const D&)…` signature; None with `...` or a macro in their place.
fn parameter_count(signature: &str) -> Option<usize> {
    if signature.contains("...") {
        return None;
    }
    let (mut depth, mut count, mut any) = (0i32, 1usize, false);
    for c in signature.strip_prefix('(')?.chars() {
        match c {
            ')' if depth == 0 => return Some(if any { count } else { 0 }),
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => count += 1,
            _ => {}
        }
        any |= !c.is_whitespace();
    }
    None
}

fn lookup(
    ir: &codegraph_parser_api::CodeIR,
    evidence: &Evidence,
    definitions: &std::collections::HashMap<&str, Vec<usize>>,
    site: &CallEvidence,
    binding: &str,
    scope: Option<&str>,
) -> Result<(usize, String), &'static str> {
    if scope.is_some_and(|s| !evidence.namespaces.contains(s)) {
        return Err("unsupported_owner");
    }
    let mut keys = Vec::new();
    if binding.starts_with("::") {
        keys.push(binding.trim_start_matches("::").to_owned());
    } else {
        let mut scope = scope;
        while let Some(prefix) = scope {
            keys.push(format!("{prefix}::{binding}"));
            scope = prefix.rsplit_once("::").map(|(parent, _)| parent);
        }
        keys.push(binding.to_owned());
    }
    for key in keys {
        if evidence.declarations.contains(&key) {
            return Err("declaration_ambiguity");
        }
        let Some(indices) = definitions.get(key.as_str()) else {
            // a class of a nearer namespace ends the lookup
            if !binding.contains("::") && ir.classes.iter().any(|c| c.name == key) {
                return Err("missing_definition");
            }
            // Qualified lookup binds the first namespace component before looking
            // for its members. A missing member cannot restart outer lookup.
            if let Some((first, _)) = binding.trim_start_matches("::").split_once("::") {
                let prefix = key
                    .strip_suffix(binding.trim_start_matches("::"))
                    .unwrap_or("");
                if evidence.namespaces.contains(&format!("{prefix}{first}")) {
                    return Err("missing_namespace_member");
                }
            }
            continue;
        };
        // a bodyless declaration with the parameter signature of a definition of the
        // same key redeclares it: it is not another entity of the key
        let indices: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&j| {
                !(is_redeclaration(ir, evidence, j)
                    && indices.iter().any(|&k| {
                        k != j
                            && (ir.functions[k].body_prefix.is_some() || evidence.functions[k].special_definition.is_some())
                            && same_signature(evidence, k, j)
                    }))
            })
            .collect();
        if indices.len() != 1 {
            if indices.iter().any(|&j| evidence.functions[j].template_target) {
                return Err("overloaded_template");
            }
            return Err("ambiguous_definition");
        }
        let i = indices[0];
        // a namespace-scope function template is a target
        let template = evidence.functions[i].template_target;
        if (evidence.functions[i].definition_reason.is_some() && !template)
            || ir.functions[i].parent_class.is_some()
        {
            return Err("unsupported_definition");
        }
        // an explicit specialization or another function of the same name
        if template
            && ir.functions.iter().enumerate().any(|(j, f)| {
                j != i
                    && without_template_arguments(f.name.trim_start_matches("::")).as_deref() == Some(key.as_str())
                    // a prototype redeclaring the target is not another function
                    && !(is_redeclaration(ir, evidence, j) && same_signature(evidence, j, i))
            })
        {
            return Err("overloaded_template");
        }
        if key
            .rsplit_once("::")
            .is_some_and(|(prefix, _)| !evidence.namespaces.contains(prefix))
        {
            return Err("unsupported_definition");
        }
        if evidence.functions[i].start_byte > site.start_byte {
            return Err("definition_not_visible");
        }
        // a definition in a preprocessor branch binds only calls in that branch or in a
        // branch selected by the same conditions; or by conditions implying its own
        if let Some((start, end, key)) = &evidence.functions[i].branch {
            if (site.start_byte < *start || site.start_byte >= *end)
                && !site.branches.contains(key)
                && !crate::preproc_logic::implies(&site.branches, key)
            {
                return Err("conditional_definition");
            }
        }
        // a function that takes fewer arguments is not the one called: another file declares it
        if let (Some(given), Some(signature)) = (site.arguments, evidence.functions[i].parameter_signature.as_deref()) {
            if parameter_count(signature).is_some_and(|most| given > most) {
                return Err("missing_definition");
            }
        }
        return Ok((i, key));
    }
    Err("missing_definition")
}

/// The type a declaration of an enclosing block gives to the type name `n`: Some(None) for a form not read.
fn block_type(n: Node, source: &[u8]) -> Option<Option<String>> {
    let name = text(n, source);
    let mut from = n;
    while let Some(p) = from.parent() {
        if matches!(p.kind(), "function_definition" | "translation_unit" | "declaration_list" | "field_declaration_list") {
            return None;
        }
        if p.kind() == "compound_statement" {
            let mut c = p.walk();
            let before: Vec<Node> = p.named_children(&mut c)
                .take_while(|k| k.end_byte() <= from.start_byte())
                .filter(|k| matches!(k.kind(), "alias_declaration" | "type_definition" | "using_declaration" | "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" | "declaration"))
                .collect();
            for k in before.into_iter().rev() {
                match k.kind() {
                    "alias_declaration" if k.child_by_field_name("name").is_some_and(|x| text(x, source) == name) => {
                        return Some(k.child_by_field_name("type").map(|t| text(t, source).split_whitespace().collect::<Vec<_>>().join(" ")));
                    }
                    "type_definition" => {
                        let mut c = k.walk();
                        let declarators: Vec<Node> = k.children_by_field_name("declarator", &mut c).collect();
                        for d in declarators {
                            if text(d, source).split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == name) {
                                return Some((d.kind() == "type_identifier").then(|| k.child_by_field_name("type").map(|t| text(t, source).split_whitespace().collect::<Vec<_>>().join(" "))).flatten());
                            }
                        }
                    }
                    "using_declaration" if using_name(k, source) == name => return Some(using_text(k, source)),
                    // (a local class is a class of the graph: found by its name and its place)
                    "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier"
                        if k.child_by_field_name("body").is_some() && k.child_by_field_name("name").is_some_and(|x| text(x, source) == name) => return None,
                    "declaration" if k.child_by_field_name("type").is_some_and(|t| t.child_by_field_name("body").is_some()
                        && t.child_by_field_name("name").is_some_and(|x| text(x, source) == name)) => return None,
                    _ => {}
                }
            }
        }
        from = p;
    }
    None
}

/// See [`crate::declared_locals`].
pub(crate) fn declared_locals(text: &str) -> Vec<(String, serde_json::Value)> {
    let source = format!("void f() {{ {}; 0; }}", text.trim_end_matches([';', ' ']));
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&tree_sitter_cpp::LANGUAGE.into()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(&source, None).filter(|t| !t.root_node().has_error()) else { return Vec::new() };
    let Some(body) = tree.root_node().named_child(0).and_then(|f| f.child_by_field_name("body")) else { return Vec::new() };
    let mut c = body.walk();
    let all: Vec<Node> = body.named_children(&mut c).collect();
    let Some(last) = all.last().copied() else { return Vec::new() };
    let mut names = Vec::new();
    for d in all.iter().filter(|n| n.kind() == "declaration") {
        let mut own = HashSet::new();
        declaration_names(*d, source.as_bytes(), &mut own);
        names.extend(own);
    }
    names.sort();
    names.into_iter().filter_map(|name| receiver_expr::local_value(&name, last, source.as_bytes()).map(|v| (name, v))).collect()
}

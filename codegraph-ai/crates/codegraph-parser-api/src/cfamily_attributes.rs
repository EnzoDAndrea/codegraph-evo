// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! the attributes of C,
//! C++ and Objective-C — standard `[[a, ns::b(x)]]` (also `[[using ns: a, b]]`), GNU `__attribute__((a, b(x)))` and
//! `__declspec(a b(x))` — as `annotation_uses` (text only) of the node that owns the
//! attributed element: functions, methods, constructors and destructors (`function`/`method`, also bodyless
//! declarations), types (`type`), type aliases (`type` of the alias node), data members (`field:<name>`), Objective-C
//! properties (`property:<name>`), parameters (`parameter:<name>`), enumerators (`enumerator:<name>`), local
//! variables (`variable:<name>` of the function), namespace-scope variables and namespaces (`variable:<name>`,
//! `namespace:<name>` of the file) and statement attributes (`statement` of the function).
//!
//! Two passes, independent of how each grammar reads attribute syntax:
//! 1. `scan`: a lexical scan of the original text (comments, string/char/raw-string literals and preprocessor lines
//!    skipped) finds every attribute specifier; `[[` opens one only when what follows is an attribute list closed by
//!    `]]` (never a subscript `a[b[i]]` nor an Objective-C message `[[obj alloc] init]`). Same-file object- and
//!    function-like macros whose replacement is only attribute specifiers are attribute uses where they are invoked.
//! 2. `annotate`: the text is parsed again with every attribute blanked (offsets and lines unchanged); the element of
//!    each attribute follows from where its blank lies in that tree (the declarator it follows, otherwise the
//!    declaration, parameter, enumerator, statement or namespace that follows or contains it), and its owner node is
//!    found among the nodes the file contains by line range and name.
//!
//! the file also records its attribute-macro definitions
//! (`cfamily_attribute_macros`: `#if` variants, references to other macros, declaration keywords) and, on the owner
//! nodes, the sites of macros it does not define (`cfamily_attribute_macro_sites`); the server expands them with the
//! definitions of the files the `#include`s reach (`codegraph-server` `cfamily_attribute_bindings`). Same-file
//! macros with several or conditional variants give `conditional` uses.
use codegraph::{CodeGraph, Direction, EdgeType, NodeId, NodeType, PropertyMap};
use std::collections::{HashMap, HashSet, VecDeque};
use tree_sitter::{Language, Node, Parser};

/// One attribute of a specifier: `ns::name` as written (GNU/declspec names without `__` decoration), and the text of
/// its argument list without the parentheses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeItem {
    pub name: String,
    pub value: Option<String>,
}

/// An attribute specifier (or a same-file attribute macro invocation) of the text: byte range and attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeSpan {
    pub start: usize,
    pub end: usize,
    pub items: Vec<AttributeItem>,
    /// the same-file macro whose invocation this is
    pub macro_name: Option<String>,
    /// the macro has several or conditional (`#if`) variants
    pub conditional: bool,
    /// the engine's attribute-free reparse may blank it (false for a macro whose expansion also holds
    /// declaration keywords or non-attribute variants: `static __inline__ __attribute__((…))`)
    pub engine_blank: bool,
}

/// one reference of an attribute-macro definition to another macro (`#define MY_API OTHER_EXPORT`), with the
/// arguments of a function-like invocation as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroReference {
    pub name: String,
    pub args: Option<Vec<String>>,
}

/// what the replacement of a `#define` is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacroKind {
    /// attribute specifiers, declaration keywords and references to other macros only
    Attribute { items: Vec<AttributeItem>, refs: Vec<MacroReference>, keywords: bool },
    /// nothing
    Empty,
    /// anything else
    Other,
}

/// a `#define` of the file, with whether it lies in a `#if` group (the include guard excluded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroDefinition {
    pub name: String,
    pub parameters: Option<Vec<String>>,
    pub kind: MacroKind,
    pub conditional: bool,
}

/// the expansion of a macro through its variants and references: the attributes with the file of the
/// definition that writes them (None: the lookup's own file), whether a variant set had more than one or conditional
/// variants, whether some variant named a macro the lookup does not know (that variant gives nothing), whether the
/// name itself is unknown, and whether a variant held declaration keywords or non-attribute text.
#[derive(Debug, Clone, Default)]
pub struct Expansion {
    pub items: Vec<(AttributeItem, Option<String>)>,
    pub conditional: bool,
    pub unresolved_reference: bool,
    pub unknown: bool,
    pub keywords: bool,
    pub other: bool,
}

/// Declaration keywords an attribute macro may hold besides its attributes (`XXH_FORCE_INLINE` = `static __inline__
/// __attribute__((always_inline, unused))`); they are not uses.
const MACRO_KEYWORDS: &[&str] =
    &["static", "inline", "__inline", "__inline__", "extern", "__forceinline", "constexpr", "_Noreturn", "__extension__"];

/// Reserved words that make a replacement non-attribute text (`#define BOOL int`).
const RESERVED: &[&str] = &[
    "auto", "bool", "break", "case", "char", "class", "const", "continue", "default", "delete", "do", "double", "else",
    "enum", "explicit", "float", "for", "friend", "goto", "if", "int", "long", "mutable", "namespace", "new",
    "noexcept", "operator", "private", "protected", "public", "register", "return", "short", "signed", "sizeof",
    "struct", "switch", "template", "this", "throw", "typedef", "typename", "union", "unsigned", "using", "virtual",
    "void", "volatile", "while", "_Bool", "restrict", "__restrict", "__restrict__", "nullptr", "true", "false",
    "NULL", "decltype", "typeof", "__typeof__", "__typeof", "asm", "__asm__", "_Alignas", "alignas", "do", "id",
    "instancetype", "self", "super", "nil", "YES", "NO",
];

fn substitute(value: &str, parameters: &[String], args: &[String]) -> String {
    let mut result = String::new();
    let vb = value.as_bytes();
    let mut k = 0;
    while k < vb.len() {
        if is_ident_start(vb[k]) {
            let e = ident_end(vb, k);
            let token = &value[k..e];
            match parameters.iter().position(|p| p == token) {
                Some(p) => result.push_str(args.get(p).map(String::as_str).unwrap_or("")),
                None => result.push_str(token),
            }
            k = e;
        } else if vb[k] == b'"' || vb[k] == b'\'' {
            let e = skip_quoted(vb, k).min(vb.len());
            result.push_str(&value[k..e]);
            k = e;
        } else {
            let ch = value[k..].chars().next().unwrap();
            result.push(ch);
            k += ch.len_utf8();
        }
    }
    result
}

/// the expansion of `name` (invoked with `args` when function-like) through the variants `lookup` gives
/// (definition, file of the definition), references followed up to depth 8 (cycles stop).
pub fn expand(
    name: &str,
    args: Option<&[String]>,
    lookup: &dyn Fn(&str) -> Vec<(MacroDefinition, Option<String>)>,
) -> Expansion {
    let mut out = Expansion::default();
    let mut stack = Vec::new();
    expand_into(name, args, lookup, 0, &mut stack, &mut out);
    out
}

fn expand_into(
    name: &str,
    args: Option<&[String]>,
    lookup: &dyn Fn(&str) -> Vec<(MacroDefinition, Option<String>)>,
    depth: usize,
    stack: &mut Vec<String>,
    out: &mut Expansion,
) -> bool {
    if depth > 8 || stack.iter().any(|s| s == name) {
        return false;
    }
    let variants = lookup(name);
    if variants.is_empty() {
        if depth == 0 {
            out.unknown = true;
        }
        return false;
    }
    if variants.len() > 1 || variants.iter().any(|(d, _)| d.conditional) {
        out.conditional = true;
    }
    stack.push(name.to_owned());
    for (definition, file) in &variants {
        match &definition.kind {
            MacroKind::Empty => {}
            MacroKind::Other => out.other = true,
            MacroKind::Attribute { items, refs, keywords } => {
                // a function-like macro written without arguments is not its invocation
                let (parameters, actual): (&[String], &[String]) = match (&definition.parameters, args) {
                    (Some(p), Some(a)) => (p.as_slice(), a),
                    (Some(_), None) => continue,
                    (None, _) => (&[], &[]),
                };
                let mut variant: Vec<(AttributeItem, Option<String>)> = items
                    .iter()
                    .map(|i| {
                        let value = i.value.as_deref().map(|v| substitute(v, parameters, actual));
                        (AttributeItem { name: i.name.clone(), value }, file.clone())
                    })
                    .collect();
                let mut resolved = true;
                for r in refs {
                    let ref_args: Option<Vec<String>> =
                        r.args.as_ref().map(|a| a.iter().map(|x| substitute(x, parameters, actual)).collect());
                    let mut inner = Expansion::default();
                    if !expand_into(&r.name, ref_args.as_deref(), lookup, depth + 1, stack, &mut inner) {
                        resolved = false;
                        break;
                    }
                    out.conditional |= inner.conditional;
                    out.keywords |= inner.keywords;
                    out.other |= inner.other;
                    if inner.unresolved_reference {
                        resolved = false;
                        break;
                    }
                    variant.extend(inner.items);
                }
                if !resolved {
                    out.unresolved_reference = true;
                    continue;
                }
                out.keywords |= *keywords;
                for v in variant {
                    if !out.items.contains(&v) {
                        out.items.push(v);
                    }
                }
            }
        }
    }
    stack.pop();
    true
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

/// Index after the whitespace and comments from `i`.
fn skip_ws(b: &[u8], mut i: usize) -> usize {
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            i = b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + 2 + p + 2);
        } else {
            return i;
        }
    }
}

/// Index after the comment opened at `i` (`//` to the end of the line, `/* */`), whitespace after it not included.
fn comment_end(b: &[u8], i: usize) -> usize {
    if b[i..].starts_with(b"//") {
        let mut j = i;
        while j < b.len() && b[j] != b'\n' {
            j += 1;
        }
        j
    } else {
        b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |p| i + 2 + p + 2)
    }
}

/// Index after the quoted literal opened at `i` (`"…"` or `'…'`, escapes honoured, unterminated at end of line).
fn skip_quoted(b: &[u8], i: usize) -> usize {
    let quote = b[i];
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'\n' => return j,
            c if c == quote => return j + 1,
            _ => j += 1,
        }
    }
    b.len()
}

/// Index after the raw string literal whose `"` is at `i` (`R"delim(…)delim"`).
fn skip_raw(b: &[u8], i: usize) -> usize {
    let Some(open) = b[i + 1..].iter().position(|&c| c == b'(' || c == b'\n' || c == b'"') else { return b.len() };
    if b[i + 1 + open] != b'(' {
        return skip_quoted(b, i);
    }
    let delim = &b[i + 1..i + 1 + open];
    let mut close = Vec::with_capacity(delim.len() + 2);
    close.push(b')');
    close.extend_from_slice(delim);
    close.push(b'"');
    let body = i + 1 + open + 1;
    b[body..].windows(close.len()).position(|w| w == close.as_slice()).map_or(b.len(), |p| body + p + close.len())
}

/// Index after the identifier at `i`.
fn ident_end(b: &[u8], i: usize) -> usize {
    let mut j = i;
    while j < b.len() && is_ident(b[j]) {
        j += 1;
    }
    j
}

/// Index after the parenthesized group opened at `i` (literals and comments skipped), or None when unbalanced.
pub(crate) fn balanced(b: &[u8], i: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    let mut j = i;
    while j < b.len() {
        match b[j] {
            b'"' | b'\'' => {
                j = skip_quoted(b, j);
                continue;
            }
            b'/' if b[j..].starts_with(b"//") || b[j..].starts_with(b"/*") => {
                j = skip_ws(b, j);
                continue;
            }
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(j + 1);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn text(b: &[u8], start: usize, end: usize) -> String {
    String::from_utf8_lossy(&b[start..end]).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn undecorated(name: &str) -> String {
    let trimmed = name.trim_matches('_');
    if trimmed.is_empty() { name.to_owned() } else { trimmed.to_owned() }
}

/// `[[…]]` from the `[[` at `i`: (end, attributes) when the brackets hold an attribute list
/// (`using ns:`? then `name(::name)* (args)? ...?` items separated by commas) closed by `]]`.
fn standard(b: &[u8], i: usize) -> Option<(usize, Vec<AttributeItem>)> {
    let mut j = skip_ws(b, i + 2);
    let mut namespace = None;
    if b[j..].starts_with(b"using") && b.get(j + 5).is_some_and(|c| !is_ident(*c)) {
        let k = skip_ws(b, j + 5);
        if !b.get(k).is_some_and(|c| is_ident_start(*c)) {
            return None;
        }
        let mut end = ident_end(b, k);
        while b[end..].starts_with(b"::") && b.get(end + 2).is_some_and(|c| is_ident_start(*c)) {
            end = ident_end(b, end + 2);
        }
        let colon = skip_ws(b, end);
        if b.get(colon) != Some(&b':') || b.get(colon + 1) == Some(&b':') {
            return None;
        }
        namespace = Some(String::from_utf8_lossy(&b[k..end]).into_owned());
        j = colon + 1;
    }
    let mut items = Vec::new();
    loop {
        j = skip_ws(b, j);
        if b[j..].starts_with(b"]]") {
            return Some((j + 2, items));
        }
        if b.get(j) == Some(&b',') {
            j += 1;
            continue;
        }
        if !b.get(j).is_some_and(|c| is_ident_start(*c)) {
            return None;
        }
        let start = j;
        let mut end = ident_end(b, j);
        loop {
            let k = skip_ws(b, end);
            if b[k..].starts_with(b"::") {
                let n = skip_ws(b, k + 2);
                if b.get(n).is_some_and(|c| is_ident_start(*c)) {
                    end = ident_end(b, n);
                    continue;
                }
                return None;
            }
            break;
        }
        let written: String = String::from_utf8_lossy(&b[start..end]).chars().filter(|c| !c.is_whitespace()).collect();
        let name = match &namespace {
            Some(ns) => format!("{ns}::{written}"),
            None => written,
        };
        j = skip_ws(b, end);
        let mut value = None;
        if b.get(j) == Some(&b'(') {
            let close = balanced(b, j, b'(', b')')?;
            value = Some(text(b, j + 1, close - 1));
            j = skip_ws(b, close);
        }
        if b[j..].starts_with(b"...") {
            j = skip_ws(b, j + 3);
        }
        items.push(AttributeItem { name, value });
        if b[j..].starts_with(b"]]") {
            return Some((j + 2, items));
        }
        if b.get(j) != Some(&b',') {
            return None;
        }
        j += 1;
    }
}

/// The `name (args)?` items of the text between `start` and `end`, separated by commas (GNU) or by commas and
/// whitespace (`__declspec`), names without `__` decoration.
fn items(b: &[u8], start: usize, end: usize) -> Vec<AttributeItem> {
    let mut out = Vec::new();
    let mut j = start;
    while j < end {
        j = skip_ws(b, j);
        if j >= end {
            break;
        }
        if !is_ident_start(b[j]) {
            // an item that is not a name (`__attribute__((,))`): to the next top-level comma
            let mut depth = 0i32;
            while j < end && !(depth == 0 && b[j] == b',') {
                match b[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    b'"' | b'\'' => {
                        j = skip_quoted(b, j);
                        continue;
                    }
                    _ => {}
                }
                j += 1;
            }
            j += 1;
            continue;
        }
        let name_end = ident_end(b, j);
        let name = undecorated(&String::from_utf8_lossy(&b[j..name_end]));
        j = skip_ws(b, name_end);
        let mut value = None;
        if j < end && b[j] == b'(' {
            match balanced(b, j, b'(', b')') {
                Some(close) if close <= end => {
                    value = Some(text(b, j + 1, close - 1));
                    j = close;
                }
                _ => j = end,
            }
        }
        out.push(AttributeItem { name, value });
        j = skip_ws(b, j);
        if j < end && b[j] == b',' {
            j += 1;
        }
    }
    out
}

/// `__attribute__ ((…))` from the end `j` of the keyword: (end, attributes).
fn gnu(b: &[u8], j: usize) -> Option<(usize, Vec<AttributeItem>)> {
    let open = skip_ws(b, j);
    if b.get(open) != Some(&b'(') {
        return None;
    }
    let inner = skip_ws(b, open + 1);
    if b.get(inner) != Some(&b'(') {
        return None;
    }
    let close = balanced(b, open, b'(', b')')?;
    let inner_close = balanced(b, inner, b'(', b')')?;
    Some((close, items(b, inner + 1, inner_close - 1)))
}

/// `__declspec(…)` from the end `j` of the keyword: (end, attributes).
fn declspec(b: &[u8], j: usize) -> Option<(usize, Vec<AttributeItem>)> {
    let open = skip_ws(b, j);
    if b.get(open) != Some(&b'(') {
        return None;
    }
    let close = balanced(b, open, b'(', b')')?;
    Some((close, items(b, open + 1, close - 1)))
}

/// the `#define NAME …` / `#define NAME(a, b) …` of the directive `[start, end)`: name, parameters and what
/// the replacement is (`conditional` is set by the caller).
fn definition(b: &[u8], start: usize, end: usize) -> Option<MacroDefinition> {
    let line = &b[start..end];
    let hash = line.iter().position(|&c| c == b'#')?;
    let mut j = start + hash + 1;
    while j < end && (b[j] == b' ' || b[j] == b'\t') {
        j += 1;
    }
    if !b[j..end].starts_with(b"define") {
        return None;
    }
    j += 6;
    if j >= end || !(b[j] == b' ' || b[j] == b'\t') {
        return None;
    }
    while j < end && (b[j] == b' ' || b[j] == b'\t') {
        j += 1;
    }
    if j >= end || !is_ident_start(b[j]) {
        return None;
    }
    let name_end = ident_end(b, j).min(end);
    let name = String::from_utf8_lossy(&b[j..name_end]).into_owned();
    let mut parameters = None;
    let mut body = name_end;
    if b.get(name_end) == Some(&b'(') {
        let close = balanced(b, name_end, b'(', b')').filter(|c| *c <= end)?;
        parameters = Some(
            String::from_utf8_lossy(&b[name_end + 1..close - 1])
                .split(',')
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>(),
        );
        body = close;
    }
    // the replacement with its line continuations and comments as whitespace
    let mut replacement: Vec<u8> = b[body..end].to_vec();
    let mut k = 0;
    while k < replacement.len() {
        if replacement[k] == b'\\' && replacement.get(k + 1).is_none_or(|c| *c == b'\n' || *c == b'\r') {
            replacement[k] = b' ';
        } else if replacement[k..].starts_with(b"/*") {
            let e = comment_end(&replacement, k).min(replacement.len());
            for c in &mut replacement[k..e] {
                *c = b' ';
            }
            k = e;
            continue;
        } else if replacement[k..].starts_with(b"//") {
            for c in &mut replacement[k..] {
                *c = b' ';
            }
            break;
        } else if replacement[k] == b'"' || replacement[k] == b'\'' {
            k = skip_quoted(&replacement, k);
            continue;
        }
        k += 1;
    }
    let kind = replacement_kind(&replacement, parameters.as_deref().unwrap_or(&[]));
    Some(MacroDefinition { name, parameters, kind, conditional: false })
}

/// a replacement of attribute specifiers, declaration keywords and references to other macros only is an
/// attribute macro; nothing is empty; anything else (a parameter, a reserved word, a literal, punctuation) is other.
fn replacement_kind(r: &[u8], parameters: &[String]) -> MacroKind {
    let mut items = Vec::new();
    let mut refs = Vec::new();
    let mut keywords = false;
    let mut i = 0;
    let n = r.len();
    let mut any = false;
    while i < n {
        i = skip_ws(r, i).min(n);
        if i >= n {
            break;
        }
        any = true;
        if r[i..].starts_with(b"[[") {
            if let Some((e, found)) = standard(r, i).filter(|(e, _)| *e <= n) {
                items.extend(found);
                i = e;
                continue;
            }
            return MacroKind::Other;
        }
        if !is_ident_start(r[i]) {
            return MacroKind::Other;
        }
        let j = ident_end(r, i);
        let word = String::from_utf8_lossy(&r[i..j]).into_owned();
        let found = match word.as_str() {
            "__attribute__" | "__attribute" => gnu(r, j),
            "__declspec" => declspec(r, j),
            _ => None,
        };
        if let Some((e, found)) = found.filter(|(e, _)| *e <= n) {
            items.extend(found);
            i = e;
            continue;
        }
        if MACRO_KEYWORDS.contains(&word.as_str()) {
            keywords = true;
            i = j;
            continue;
        }
        if RESERVED.contains(&word.as_str()) || parameters.iter().any(|p| *p == word) || word.starts_with("__builtin") {
            return MacroKind::Other;
        }
        let open = skip_ws(r, j);
        if r.get(open) == Some(&b'(') {
            match invocation_arguments(r, open).filter(|(e, _)| *e <= n) {
                Some((e, args)) => {
                    refs.push(MacroReference { name: word, args: Some(args) });
                    i = e;
                }
                None => return MacroKind::Other,
            }
            continue;
        }
        refs.push(MacroReference { name: word, args: None });
        i = j;
    }
    if !any {
        return MacroKind::Empty;
    }
    MacroKind::Attribute { items, refs, keywords }
}

/// The arguments of the macro invocation whose `(` is at `open`: (end, top-level comma-separated texts).
fn invocation_arguments(b: &[u8], open: usize) -> Option<(usize, Vec<String>)> {
    let close = balanced(b, open, b'(', b')')?;
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut from = open + 1;
    let mut j = open + 1;
    while j < close - 1 {
        match b[j] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'"' | b'\'' => {
                j = skip_quoted(b, j);
                continue;
            }
            b',' if depth == 0 => {
                args.push(text(b, from, j));
                from = j + 1;
            }
            _ => {}
        }
        j += 1;
    }
    args.push(text(b, from, close - 1));
    Some((close, args))
}

/// Every attribute specifier of the text, in source order.
pub fn scan(source: &str) -> Vec<AttributeSpan> {
    scan_all(source).spans
}

/// an invocation of a macro the file does not define as attributes (a name with the macro convention, or a
/// same-file macro naming macros the file does not define), candidate site of an attribute macro of another file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteCandidate {
    pub start: usize,
    pub end: usize,
    pub name: String,
    pub args: Option<Vec<String>>,
}

/// The lexical facts of a file: attribute spans, candidate sites, `#define`s (attribute and empty ones with their
/// variants; the names of the others).
#[derive(Debug, Clone, Default)]
pub struct Scanned {
    pub spans: Vec<AttributeSpan>,
    pub sites: Vec<SiteCandidate>,
    pub definitions: Vec<MacroDefinition>,
    pub other_macros: Vec<String>,
}

/// The macro naming convention: upper case, digits and `_`, at least two characters with a letter.
pub fn macro_convention(word: &str) -> bool {
    word.len() >= 2
        && word.bytes().any(|c| c.is_ascii_uppercase())
        && word.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
}

/// The directive keyword and its first word (`#  ifndef X` → (`ifndef`, `X`)).
fn directive_words(b: &[u8], start: usize, end: usize) -> (String, String) {
    let line = String::from_utf8_lossy(&b[start..end]).replace("\\\n", " ");
    let rest = line.trim_start().trim_start_matches('#').trim_start();
    let keyword: String = rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    let after = rest[keyword.len()..].trim_start();
    let word: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '!' || *c == '(' || *c == ' ').collect();
    (keyword, word)
}

/// The name an include guard opens with: `#ifndef G` or `#if !defined(G)` / `#if !defined G`.
fn guard_name(keyword: &str, word: &str) -> Option<String> {
    let name = match keyword {
        "ifndef" => word.trim().to_owned(),
        "if" => {
            let w = word.replace(' ', "");
            let w = w.strip_prefix("!defined")?;
            w.trim_start_matches('(').trim_end_matches(')').to_owned()
        }
        _ => return None,
    };
    let name: String = name.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    (!name.is_empty()).then_some(name)
}

/// The byte ranges of the preprocessor directives (with their continuations), lexically.
fn directive_ranges(b: &[u8]) -> Vec<(usize, usize)> {
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < n {
        let c = b[i];
        if c == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if line_start && c == b'#' {
            let start = i;
            i = directive_end(b, i);
            out.push((start, i));
            continue;
        }
        if b[i..].starts_with(b"//") || b[i..].starts_with(b"/*") {
            i = comment_end(b, i);
            continue;
        }
        line_start = false;
        if c == b'"' || c == b'\'' {
            i = skip_quoted(b, i);
            continue;
        }
        i += 1;
    }
    out
}

/// The end of the directive starting at `i` (continuations, comments and literals inside it).
pub(crate) fn directive_end(b: &[u8], mut i: usize) -> usize {
    let n = b.len();
    while i < n && b[i] != b'\n' {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'\n') {
            i += 2;
            continue;
        }
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n') {
            i += 3;
            continue;
        }
        if b[i..].starts_with(b"/*") {
            i = comment_end(b, i);
            continue;
        }
        if b[i..].starts_with(b"//") {
            break;
        }
        if b[i] == b'"' || b[i] == b'\'' {
            i = skip_quoted(b, i);
            continue;
        }
        i += 1;
    }
    i
}

/// the variants of the macros defined so far (`#undef` forgets them).
type Variants = HashMap<String, Vec<MacroDefinition>>;

/// Every attribute specifier, attribute-macro invocation, candidate site and `#define` of the text, in source order
pub fn scan_all(source: &str) -> Scanned {
    let b = source.as_bytes();
    let n = b.len();
    let mut out = Scanned::default();
    let mut macros: Variants = HashMap::new();
    let mut other: HashSet<String> = HashSet::new();
    // the include guard: first directive `#ifndef G`, second `#define G`, last `#endif`
    let directives = directive_ranges(b);
    let guard = (directives.len() >= 3)
        .then(|| {
            let (k0, w0) = directive_words(b, directives[0].0, directives[0].1);
            let (k1, w1) = directive_words(b, directives[1].0, directives[1].1);
            let (kl, _) = directive_words(b, directives[directives.len() - 1].0, directives[directives.len() - 1].1);
            let g = guard_name(&k0, &w0)?;
            let defined: String = w1.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            (k1 == "define" && defined == g && kl == "endif").then_some(())
        })
        .flatten()
        .is_some();
    let mut directive_index = 0usize;
    let mut depth = 0usize;
    let mut i = 0;
    let mut line_start = true;
    while i < n {
        let c = b[i];
        if c == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if line_start && c == b'#' {
            // a preprocessor directive with its continuations: conditional groups, `#define`, `#undef`
            let start = i;
            i = directive_end(b, i);
            let index = directive_index;
            directive_index += 1;
            let guarded = guard && (index == 0 || index + 1 == directives.len());
            let (keyword, word) = directive_words(b, start, i);
            match keyword.as_str() {
                "if" | "ifdef" | "ifndef" if !guarded => depth += 1,
                "endif" if !guarded => depth = depth.saturating_sub(1),
                "undef" => {
                    let name: String = word.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                    macros.remove(&name);
                    if depth == 0 {
                        // what the file leaves defined is what an includer sees
                        out.definitions.retain(|d| d.name != name);
                    }
                }
                "define" => {
                    if let Some(mut d) = definition(b, start, i) {
                        d.conditional = depth > 0;
                        let variants = macros.entry(d.name.clone()).or_default();
                        if !d.conditional && variants.iter().all(|v| !v.conditional) {
                            variants.clear();
                            out.definitions.retain(|x| x.name != d.name);
                        }
                        variants.push(d.clone());
                        match d.kind {
                            MacroKind::Other => {
                                if other.insert(d.name.clone()) {
                                    out.other_macros.push(d.name.clone());
                                }
                            }
                            _ => out.definitions.push(d),
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if b[i..].starts_with(b"//") || b[i..].starts_with(b"/*") {
            // a comment keeps the line's start state (`/* c */ #define …` is still a directive)
            i = comment_end(b, i);
            continue;
        }
        line_start = false;
        if c == b'"' || c == b'\'' {
            i = skip_quoted(b, i);
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            // a pp-number, digit separators (`1'000`) and exponent signs included
            let mut j = i + 1;
            while j < n {
                let d = b[j];
                if is_ident(d) || d == b'.' {
                    j += 1;
                } else if d == b'\'' && b.get(j + 1).is_some_and(|x| is_ident(*x)) {
                    j += 2;
                } else if (d == b'+' || d == b'-') && matches!(b[j - 1], b'e' | b'E' | b'p' | b'P') {
                    j += 1;
                } else {
                    break;
                }
            }
            i = j;
            continue;
        }
        if is_ident_start(c) {
            let j = ident_end(b, i);
            let word = &b[i..j];
            if b.get(j) == Some(&b'"') && matches!(word, b"R" | b"u8R" | b"uR" | b"UR" | b"LR") {
                i = skip_raw(b, j);
                continue;
            }
            if matches!(b.get(j), Some(b'"') | Some(b'\'')) && matches!(word, b"u8" | b"u" | b"U" | b"L") {
                i = skip_quoted(b, j);
                continue;
            }
            let found = match word {
                b"__attribute__" | b"__attribute" => gnu(b, j),
                b"__declspec" => declspec(b, j),
                _ => None,
            };
            if let Some((end, items)) = found {
                out.spans.push(AttributeSpan { start: i, end, items, macro_name: None, conditional: false, engine_blank: true });
                i = end;
                continue;
            }
            let name = String::from_utf8_lossy(word).into_owned();
            // the invocation's arguments, when the name is followed by `(`
            let open = skip_ws(b, j);
            let invocation = (b.get(open) == Some(&b'(')).then(|| invocation_arguments(b, open)).flatten();
            if let Some(variants) = macros.get(&name) {
                let function_like = variants.iter().any(|v| v.parameters.is_some());
                let (end, args) = match (&invocation, function_like) {
                    (Some((end, args)), true) => (*end, Some(args.clone())),
                    _ => (j, None),
                };
                let local = |n: &str| -> Vec<(MacroDefinition, Option<String>)> {
                    macros.get(n).map(|v| v.iter().map(|d| (d.clone(), None)).collect()).unwrap_or_default()
                };
                let expansion = expand(&name, args.as_deref(), &local);
                if expansion.unresolved_reference {
                    // a same-file macro naming macros of other files: a site, expanded by the server
                    out.sites.push(SiteCandidate { start: i, end, name, args });
                    i = end;
                    continue;
                }
                if !expansion.items.is_empty() {
                    out.spans.push(AttributeSpan {
                        start: i,
                        end,
                        items: expansion.items.into_iter().map(|(item, _)| item).collect(),
                        macro_name: Some(name),
                        conditional: expansion.conditional,
                        engine_blank: !expansion.keywords && !expansion.other,
                    });
                    i = end;
                    continue;
                }
                i = j;
                continue;
            }
            if macro_convention(&name) && !other.contains(&name) {
                let (end, args) = match &invocation {
                    Some((end, args)) => (*end, Some(args.clone())),
                    None => (j, None),
                };
                out.sites.push(SiteCandidate { start: i, end, name, args });
            }
            i = j;
            continue;
        }
        if b[i..].starts_with(b"[[") {
            if let Some((end, items)) = standard(b, i) {
                out.spans.push(AttributeSpan { start: i, end, items, macro_name: None, conditional: false, engine_blank: true });
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// The node owning an attributed element, as the blanked tree shows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Owner {
    /// function, method, constructor or destructor (definition or declaration): name line, last line, name
    Function { name_line: usize, end_line: usize, name: Option<String> },
    /// class/struct/union/enum or Objective-C container
    Type { name_line: usize, end_line: usize, name: Option<String> },
    /// `typedef`/`using` alias
    Alias { name_line: usize, end_line: usize, name: String },
    File,
}

/// An attribute use with its owner and element.
#[derive(Debug, Clone)]
struct Use {
    owner: Owner,
    element: String,
    item: AttributeItem,
    macro_name: Option<String>,
    conditional: bool,
}

/// a candidate site of an attribute macro of another file with its owner and element.
#[derive(Debug, Clone)]
struct SiteUse {
    owner: Owner,
    element: String,
    name: String,
    args: Option<Vec<String>>,
}

fn node_text(n: Node, b: &[u8]) -> String {
    String::from_utf8_lossy(&b[n.start_byte()..n.end_byte()]).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn line(n: Node) -> usize {
    n.start_position().row + 1
}

fn end_line(n: Node) -> usize {
    n.end_position().row + 1
}

const NAME_KINDS: &[&str] = &[
    "identifier",
    "field_identifier",
    "type_identifier",
    "qualified_identifier",
    "destructor_name",
    "operator_name",
    "template_function",
    "template_method",
    "operator_cast",
    "namespace_identifier",
];

/// The declared name of a declarator (through `declarator` fields, pointer/reference/array/function/parenthesized
/// declarators and Objective-C struct declarators), with its node.
fn declarator_name<'a>(d: Node<'a>) -> Option<Node<'a>> {
    let mut n = d;
    for _ in 0..32 {
        if NAME_KINDS.contains(&n.kind()) {
            return Some(n);
        }
        if let Some(inner) = n.child_by_field_name("declarator") {
            n = inner;
            continue;
        }
        let mut cursor = n.walk();
        let next = n.named_children(&mut cursor).find(|c| {
            NAME_KINDS.contains(&c.kind())
                || c.kind().ends_with("declarator")
                || c.kind() == "structured_binding_declarator"
        });
        match next {
            Some(c) => n = c,
            None => return None,
        }
    }
    None
}

/// Every name a declarator declares (`auto [a, b]` declares two).
fn declared_names(d: Node, b: &[u8]) -> Vec<String> {
    let mut n = d;
    while let Some(inner) = n.child_by_field_name("declarator") {
        n = inner;
    }
    if n.kind() == "structured_binding_declarator" {
        let mut cursor = n.walk();
        return n.named_children(&mut cursor).filter(|c| c.kind() == "identifier").map(|c| node_text(c, b)).collect();
    }
    declarator_name(d).map(|x| vec![node_text(x, b)]).unwrap_or_default()
}

/// The declarator of a declaration is (after pointer/reference/attributed wrappers of the return type) a function:
/// `T* f()`, `T& f()` and `T (f)(int)` are; `int (*fp)(int)` (a function declarator around a parenthesized pointer
/// declarator) is a variable.
fn is_function_declarator(d: Node) -> bool {
    let mut n = d;
    for _ in 0..32 {
        match n.kind() {
            "function_declarator" => {
                let pointer = n.child_by_field_name("declarator").is_some_and(|x| {
                    x.kind() == "parenthesized_declarator"
                        && x.named_child(0).is_some_and(|i| matches!(i.kind(), "pointer_declarator" | "reference_declarator"))
                });
                return !pointer;
            }
            "pointer_declarator" | "reference_declarator" | "attributed_declarator" | "init_declarator" => {
                match n.child_by_field_name("declarator").or_else(|| n.named_child(0)) {
                    Some(inner) => n = inner,
                    None => return false,
                }
            }
            _ => return false,
        }
    }
    false
}

fn declarators<'a>(n: Node<'a>) -> Vec<Node<'a>> {
    let mut cursor = n.walk();
    n.children_by_field_name("declarator", &mut cursor).collect()
}

fn function_owner(n: Node, b: &[u8]) -> Owner {
    let name = n
        .child_by_field_name("declarator")
        .and_then(declarator_name)
        .or_else(|| {
            let mut cursor = n.walk();
            let found = n.named_children(&mut cursor).find(|c| c.kind().ends_with("declarator"));
            found.and_then(declarator_name)
        });
    match n.kind() {
        // Objective-C methods are named by selector (the node's line identifies them)
        "method_declaration" | "method_definition" => Owner::Function { name_line: line(n), end_line: end_line(n), name: None },
        _ => Owner::Function {
            name_line: name.map(line).unwrap_or_else(|| line(n)),
            end_line: end_line(n),
            name: name.map(|x| node_text(x, b)),
        },
    }
}

fn type_owner(n: Node, b: &[u8]) -> Owner {
    match n.kind() {
        "class_interface" | "class_implementation" | "protocol_declaration" | "category_interface" | "category_implementation" => {
            Owner::Type { name_line: line(n), end_line: end_line(n), name: None }
        }
        _ => {
            let name = n.child_by_field_name("name");
            Owner::Type {
                name_line: name.map(line).unwrap_or_else(|| line(n)),
                end_line: end_line(n),
                name: name.map(|x| node_text(x, b)),
            }
        }
    }
}

const TYPE_KINDS: &[&str] = &["class_specifier", "struct_specifier", "union_specifier", "enum_specifier"];
const OBJC_CONTAINERS: &[&str] =
    &["class_interface", "class_implementation", "protocol_declaration", "category_interface", "category_implementation"];
const FUNCTION_KINDS: &[&str] = &["function_definition", "method_definition"];

/// The innermost function (or Objective-C method) definition around `n`.
fn enclosing_function<'a>(n: Node<'a>) -> Option<Node<'a>> {
    let mut p = n.parent();
    while let Some(x) = p {
        if FUNCTION_KINDS.contains(&x.kind()) {
            return Some(x);
        }
        p = x.parent();
    }
    None
}

/// The class, struct, union or Objective-C container around a member.
fn enclosing_type<'a>(n: Node<'a>) -> Option<Node<'a>> {
    let mut p = n.parent();
    while let Some(x) = p {
        if TYPE_KINDS.contains(&x.kind()) || OBJC_CONTAINERS.contains(&x.kind()) {
            return Some(x);
        }
        if FUNCTION_KINDS.contains(&x.kind()) {
            return None;
        }
        p = x.parent();
    }
    None
}

/// The qualified name of a namespace definition (enclosing namespaces first).
fn namespace_name(n: Node, b: &[u8]) -> String {
    let mut parts = vec![n.child_by_field_name("name").map(|x| node_text(x, b)).unwrap_or_default()];
    let mut p = n.parent();
    while let Some(x) = p {
        if x.kind() == "namespace_definition" {
            parts.push(x.child_by_field_name("name").map(|x| node_text(x, b)).unwrap_or_default());
        }
        p = x.parent();
    }
    parts.reverse();
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("::")
}

/// Uses for a statement attribute (or anything else inside a function body).
fn statement(n: Node, b: &[u8]) -> Vec<(Owner, String)> {
    match enclosing_function(n) {
        Some(f) => vec![(function_owner(f, b), "statement".to_owned())],
        None => vec![(Owner::File, "statement".to_owned())],
    }
}

/// Variables or data members declared by `decl` (only `only` when the attribute follows that declarator).
fn variables(decl: Node, only: Option<Node>, element: &str, b: &[u8]) -> Vec<String> {
    let chosen: Vec<Node> = match only {
        Some(d) => vec![d],
        None => declarators(decl),
    };
    chosen.into_iter().flat_map(|d| declared_names(d, b)).map(|name| format!("{element}:{name}")).collect()
}

/// Owner and element(s) of an attribute whose blank starts the climb at `start`; `from` is the child of each
/// ancestor the climb came from (a declarator of a declaration selects that declarator only).
fn classify(start: Node, b: &[u8]) -> Vec<(Owner, String)> {
    let mut node = start;
    let mut from: Option<Node> = None;
    let mut parameter: Option<Node> = None;
    for _ in 0..256 {
        let kind = node.kind();
        match kind {
            "lambda_expression" | "block_literal" => return statement(node, b),
            "parameter_declaration" | "optional_parameter_declaration" | "variadic_parameter_declaration" | "method_parameter" => {
                parameter = Some(node);
            }
            "enumerator" => {
                let name = node.child_by_field_name("name").map(|x| node_text(x, b)).unwrap_or_default();
                let mut p = node.parent();
                while let Some(x) = p {
                    if x.kind() == "enum_specifier" {
                        return vec![(type_owner(x, b), format!("enumerator:{name}"))];
                    }
                    p = x.parent();
                }
                return vec![(Owner::File, format!("enumerator:{name}"))];
            }
            "function_definition" | "method_definition" | "method_declaration" => {
                let owner = function_owner(node, b);
                let element = if kind.starts_with("method") { "method" } else { "function" };
                return match parameter {
                    Some(p) => vec![(owner, parameter_element(p, b))],
                    None => vec![(owner, element.to_owned())],
                };
            }
            "declaration" | "field_declaration" => {
                let all = declarators(node);
                let selected = from.filter(|f| all.iter().any(|d| d.id() == f.id()));
                if let Some(p) = parameter {
                    if all.iter().any(|d| is_function_declarator(*d)) {
                        return vec![(function_owner(node, b), parameter_element(p, b))];
                    }
                }
                let function = match selected {
                    Some(d) => is_function_declarator(d),
                    None => !all.is_empty() && all.iter().all(|d| is_function_declarator(*d)),
                };
                if function {
                    return vec![(function_owner(node, b), "function".to_owned())];
                }
                // no declarator, or attribute right after the body of the declared type: the type
                let specifier = node.child_by_field_name("type").filter(|t| TYPE_KINDS.contains(&t.kind()));
                if let Some(t) = specifier {
                    let after_type = from.is_some_and(|f| f.id() == t.id());
                    if all.is_empty() || after_type {
                        return vec![(type_owner(t, b), "type".to_owned())];
                    }
                }
                let in_type = node.parent().is_some_and(|p| {
                    matches!(p.kind(), "field_declaration_list" | "instance_variables" | "instance_variable")
                        || OBJC_CONTAINERS.contains(&p.kind())
                });
                let in_property = node.parent().is_some_and(|p| p.kind() == "property_declaration");
                if kind == "field_declaration" || in_type {
                    let element = if in_property { "property" } else { "field" };
                    let elements = variables(node, selected, element, b);
                    return match enclosing_type(node) {
                        Some(t) => elements.into_iter().map(|e| (type_owner(t, b), e)).collect(),
                        None => elements.into_iter().map(|e| (Owner::File, e)).collect(),
                    };
                }
                let elements = variables(node, selected, "variable", b);
                return match enclosing_function(node) {
                    Some(f) => elements.into_iter().map(|e| (function_owner(f, b), e)).collect(),
                    None => elements.into_iter().map(|e| (Owner::File, e)).collect(),
                };
            }
            // Objective-C `@property` and instance variables: `struct_declaration` of struct declarators
            "struct_declaration" => {
                let mut cursor = node.walk();
                let all: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() == "struct_declarator").collect();
                let selected: Vec<Node> = match from.filter(|f| f.kind() == "struct_declarator") {
                    Some(d) => vec![d],
                    None => all,
                };
                let in_property = node.parent().is_some_and(|p| p.kind() == "property_declaration");
                let element = if in_property { "property" } else { "field" };
                let names: Vec<String> =
                    selected.into_iter().flat_map(|d| declared_names(d, b)).map(|n| format!("{element}:{n}")).collect();
                return match enclosing_type(node) {
                    Some(t) => names.into_iter().map(|e| (type_owner(t, b), e)).collect(),
                    None => names.into_iter().map(|e| (Owner::File, e)).collect(),
                };
            }
            "property_declaration" => {
                // an attribute of the property outside its declaration (`@property (…) __attribute__((x)) int y;`)
                let mut cursor = node.walk();
                let found = node.named_children(&mut cursor).find(|c| c.kind() == "struct_declaration");
                if let Some(d) = found {
                    return classify(d, b);
                }
            }
            "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
                return vec![(type_owner(node, b), "type".to_owned())];
            }
            "class_interface" | "class_implementation" | "protocol_declaration" | "category_interface" | "category_implementation" => {
                return vec![(type_owner(node, b), "type".to_owned())];
            }
            "type_definition" => {
                let all = declarators(node);
                let selected: Vec<Node> = match from.filter(|f| all.iter().any(|d| d.id() == f.id())) {
                    Some(d) => vec![d],
                    None => all,
                };
                return selected
                    .into_iter()
                    .filter_map(declarator_name)
                    .map(|n| {
                        (Owner::Alias { name_line: line(n), end_line: end_line(node), name: node_text(n, b) }, "type".to_owned())
                    })
                    .collect();
            }
            "alias_declaration" => {
                let Some(n) = node.child_by_field_name("name") else { return Vec::new() };
                return vec![(Owner::Alias { name_line: line(n), end_line: end_line(node), name: node_text(n, b) }, "type".to_owned())];
            }
            "namespace_definition" => return vec![(Owner::File, format!("namespace:{}", namespace_name(node, b)))],
            "for_range_loop" => {
                if from.is_some_and(|f| node.child_by_field_name("body").is_some_and(|body| body.id() == f.id())) {
                    return statement(node, b);
                }
                let names = node.child_by_field_name("declarator").map(|d| declared_names(d, b)).unwrap_or_default();
                let owner = enclosing_function(node).map(|f| function_owner(f, b)).unwrap_or(Owner::File);
                return names.into_iter().map(|n| (owner.clone(), format!("variable:{n}"))).collect();
            }
            "translation_unit" | "declaration_list" | "field_declaration_list" | "ERROR" => return Vec::new(),
            "compound_statement" => return statement(node, b),
            _ if kind.ends_with("_statement") && kind != "compound_statement" => return statement(node, b),
            _ => {}
        }
        from = Some(node);
        match node.parent() {
            Some(p) => node = p,
            None => break,
        }
    }
    Vec::new()
}

fn parameter_element(p: Node, b: &[u8]) -> String {
    let name = p.child_by_field_name("declarator").and_then(declarator_name).map(|n| node_text(n, b)).or_else(|| {
        // Objective-C method parameter: its name is the identifier after the type
        let mut cursor = p.walk();
        let found = p.named_children(&mut cursor).filter(|c| c.kind() == "identifier").last();
        found.map(|n| node_text(n, b))
    });
    match name {
        Some(name) => format!("parameter:{name}"),
        None => {
            // unnamed: by 1-based position in its list
            let position = p.parent().map_or(1, |list| {
                let mut cursor = list.walk();
                list.named_children(&mut cursor).take_while(|c| c.id() != p.id()).filter(|c| c.kind().contains("parameter")).count() + 1
            });
            format!("parameter:#{position}")
        }
    }
}

/// Lists whose children are separate declarations, parameters or enumerators: a leading attribute goes with the
/// next child.
const LISTS: &[&str] = &[
    "translation_unit",
    "declaration_list",
    "field_declaration_list",
    "compound_statement",
    "enumerator_list",
    "parameter_list",
    "template_declaration",
    "linkage_specification",
    "preproc_if",
    "preproc_ifdef",
    "preproc_else",
    "preproc_elif",
    "instance_variables",
    "implementation_definition",
    "class_interface",
    "class_implementation",
    "protocol_declaration",
    "case_statement",
    "labeled_statement",
    "ERROR",
];

/// The node the attribute blanked at `[s, e)` goes with: the declarator, parameter or enumerator it follows
/// (only whitespace between), otherwise the next named child of the smallest node around it, otherwise that node.
fn anchor<'a>(root: Node<'a>, masked: &[u8], s: usize, e: usize) -> Option<Node<'a>> {
    let mut around = root.descendant_for_byte_range(s, e)?;
    // the smallest node strictly around the blank (a token ending at `s` or starting at `e` is not)
    while around.start_byte() > s || around.end_byte() < e || (around.child_count() == 0 && around.start_byte() >= s) {
        around = around.parent()?;
    }
    let mut cursor = around.walk();
    let children: Vec<Node> = around.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
    let prev = children.iter().rev().find(|c| c.end_byte() <= s).copied();
    let next = children.iter().find(|c| c.start_byte() >= e).copied();
    let adjacent = prev.is_some_and(|p| masked[p.end_byte()..s].iter().all(|c| c.is_ascii_whitespace()));
    if let Some(p) = prev.filter(|_| adjacent) {
        let declarator_field = {
            let mut c = around.walk();
            let found = around.children_by_field_name("declarator", &mut c).any(|d| d.id() == p.id());
            found
        };
        let follows = declarator_field
            || matches!(
                p.kind(),
                "enumerator"
                    | "parameter_declaration"
                    | "optional_parameter_declaration"
                    | "variadic_parameter_declaration"
                    | "struct_declarator"
            )
            || (around.kind() == "alias_declaration" && around.child_by_field_name("name").is_some_and(|n| n.id() == p.id()))
            || (around.kind() == "enumerator" && around.child_by_field_name("name").is_some_and(|n| n.id() == p.id()))
            // GNU: an attribute right after the body of a struct/union/enum belongs to the type
            || (TYPE_KINDS.contains(&p.kind()) && p.child_by_field_name("body").is_some());
        if follows {
            return Some(p);
        }
    }
    if LISTS.contains(&around.kind()) {
        return next;
    }
    Some(next.unwrap_or(around))
}

/// `source` with the bytes of `spans` blanked (newlines kept, so offsets and lines are unchanged; every byte of a
/// multi-byte character becomes a space, so the text stays UTF-8).
fn mask(source: &str, spans: &[AttributeSpan]) -> Vec<u8> {
    let mut masked = source.as_bytes().to_vec();
    for span in spans {
        for c in &mut masked[span.start..span.end] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    }
    masked
}

/// Facts of a parse that decide whether the attribute-free text is read instead of the original.
pub(crate) struct Structure {
    /// error and missing nodes
    pub(crate) errors: usize,
    /// the bytes of the outermost error nodes
    pub(crate) lost: usize,
    /// function definitions nested in another function definition (error recovery swallowing definitions)
    pub(crate) nested: usize,
    /// names of the function definitions without any error below them
    pub(crate) clean: HashSet<String>,
}

impl Structure {
    /// read better than `before`: fewer errors, or one error that held a good part of the file broken
    /// up into smaller ones with more functions read whole; nothing that was read whole is lost.
    pub(crate) fn better_than(&self, before: &Structure) -> bool {
        (self.errors < before.errors || self.lost * 2 < before.lost && self.clean.len() > before.clean.len())
            && self.nested <= before.nested && before.clean.is_subset(&self.clean)
    }
}

pub(crate) fn structure(root: Node, source: &[u8]) -> Structure {
    let mut out = Structure { errors: 0, lost: 0, nested: 0, clean: HashSet::new() };
    let mut lost_to = 0;
    let mut cursor = root.walk();
    let mut depth_in_function: Vec<bool> = Vec::new();
    loop {
        let n = cursor.node();
        let in_function = depth_in_function.last().copied().unwrap_or(false);
        if n.is_error() || n.is_missing() {
            out.errors += 1;
            if n.start_byte() >= lost_to {
                out.lost += n.end_byte() - n.start_byte();
                lost_to = n.end_byte();
            }
        }
        if matches!(n.kind(), "function_definition" | "method_definition") {
            if in_function {
                out.nested += 1;
            }
            if !n.has_error() {
                if let Some(name) = n.child_by_field_name("declarator").and_then(declarator_name) {
                    // (`if (…) {` read as a function is no function lost)
                    let name = node_text(name, source);
                    if !matches!(name.as_str(), "if" | "for" | "while" | "switch") {
                        out.clean.insert(name);
                    }
                }
            }
        }
        let inside = in_function || matches!(n.kind(), "function_definition" | "method_definition");
        if cursor.goto_first_child() {
            depth_in_function.push(inside);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return out;
            }
            depth_in_function.pop();
        }
    }
}

/// (adjacent cause): an attribute in a position the grammar does not accept (`enum class [[nodiscard]] E`,
/// `[[using ns: a]]`, `inline [[gnu::x]] int f()`) turns the declarations after it into syntax errors. When the parse
/// `tree` of `source` has errors, the text with every attribute specifier blanked (same offsets and lines) is read
/// instead if it parses with fewer errors, without more function definitions nested in another one (an error
/// recovery that swallows the following definitions into one body: Perl `perl.c`, 0 → 46 nested) and with every
/// function definition that was free of errors still free of errors (blanking an attribute macro between two macros
/// of other files can break a definition the original read: zstd `xxhash.h`, `XXH_FORCE_INLINE XXH_CONSTF xxh_u64
/// XXH_xorshift64(…)`); otherwise None (the original stays).
pub fn reparse_without_attributes(source: &str, tree: &tree_sitter::Tree, parser: &mut Parser) -> Option<(String, tree_sitter::Tree)> {
    if !tree.root_node().has_error() {
        return None;
    }
    let mut spans: Vec<AttributeSpan> = scan(source).into_iter().filter(|s| s.engine_blank).collect();
    spans.extend(trailing_macros(source, tree.root_node()));
    if spans.is_empty() {
        return None;
    }
    let masked = String::from_utf8(mask(source, &spans)).ok()?;
    let other = parser.parse(&masked, None)?;
    let before = structure(tree.root_node(), source.as_bytes());
    let after = structure(other.root_node(), masked.as_bytes());
    (after.errors < before.errors && after.nested <= before.nested && before.clean.is_subset(&after.clean))
        .then_some((masked, other))
}

/// invocations of macro-convention names written after a declarator's `)` up to its `;` or `{`
/// (`int logf_(const char* fmt, ...) FORMAT_ATTR(1, 2);`, `void f() OVERRIDE;`), outside function bodies: attribute
/// macros of other files the per-file parse cannot expand; only the engine's reparse blanks them (its guards apply).
fn trailing_macros(source: &str, root: Node) -> Vec<AttributeSpan> {
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let mut out = Vec::new();
    let mut k = 1;
    while k < tokens.len() {
        if tokens[k - 1].2 != b')' {
            k += 1;
            continue;
        }
        // a run of macro invocations after `)`
        let mut run: Vec<(usize, usize)> = Vec::new();
        let mut j = k;
        while j < tokens.len() && tokens[j].2 == b'a' && macro_convention(&source[tokens[j].0..tokens[j].1]) {
            let start = tokens[j].0;
            let mut end = tokens[j].1;
            j += 1;
            if j < tokens.len() && tokens[j].2 == b'(' {
                let Some(close) = balanced(b, tokens[j].0, b'(', b')') else { break };
                end = close;
                while j < tokens.len() && tokens[j].0 < close {
                    j += 1;
                }
            }
            run.push((start, end));
        }
        let closed = j < tokens.len() && matches!(tokens[j].2, b';' | b'{');
        if !run.is_empty() && closed {
            let in_body = root.descendant_for_byte_range(run[0].0, run[0].1).is_some_and(|x| {
                let mut p = Some(x);
                while let Some(y) = p {
                    if y.kind() == "compound_statement" {
                        return true;
                    }
                    p = y.parent();
                }
                false
            });
            if !in_body {
                for (start, end) in run {
                    out.push(AttributeSpan {
                        start,
                        end,
                        items: Vec::new(),
                        macro_name: None,
                        conditional: false,
                        engine_blank: true,
                    });
                }
            }
        }
        k = j.max(k + 1);
    }
    out
}

/// The significant tokens of a text: (start, end, first byte; b'a' for an identifier, b'0' for a literal, b'#' for a directive).
pub(crate) fn significant_tokens(b: &[u8]) -> Vec<(usize, usize, u8)> {
    let n = b.len();
    let mut tokens: Vec<(usize, usize, u8)> = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < n {
        let c = b[i];
        if c == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if line_start && c == b'#' {
            i = directive_end(b, i);
            // a directive separates declarations
            tokens.push((i, i, b'#'));
            continue;
        }
        if b[i..].starts_with(b"//") || b[i..].starts_with(b"/*") {
            i = comment_end(b, i);
            continue;
        }
        line_start = false;
        if c == b'"' || c == b'\'' {
            let e = skip_quoted(b, i);
            tokens.push((i, e, b'0'));
            i = e;
            continue;
        }
        if is_ident_start(c) {
            let e = ident_end(b, i);
            tokens.push((i, e, b'a'));
            i = e;
            continue;
        }
        if c.is_ascii_digit() {
            let mut e = i;
            while e < n && (is_ident(b[e]) || b[e] == b'.') {
                e += 1;
            }
            tokens.push((i, e, b'0'));
            i = e;
            continue;
        }
        tokens.push((i, i + 1, c));
        i += 1;
    }
    tokens
}

/// the attribute macros of other files written before a C declaration (`ATTR_ALLOC_SIZE(2) void* f(…);`)
/// or a parameter (`ATTR_UNUSED const int* x`): macro-convention names, with their arguments, after which a type and a name are
/// still written. Without them the grammar takes the macro for the type or for the function, and the text blanked is read instead
/// when it has fewer errors, no function definition more nested and none of the clean ones lost. C only: in C++ the class-level
/// macros are facts the server checks.
pub fn reparse_without_macros(source: &str, tree: &tree_sitter::Tree, parser: &mut Parser) -> Option<(String, tree_sitter::Tree)> {
    if !tree.root_node().has_error() {
        return None;
    }
    let spans = leading_macros(source);
    if spans.is_empty() {
        return None;
    }
    let mut attempt = |spans: &[AttributeSpan]| {
        let masked = String::from_utf8(mask(source, spans)).ok()?;
        let other = parser.parse(&masked, None)?;
        let before = structure(tree.root_node(), source.as_bytes());
        let after = structure(other.root_node(), masked.as_bytes());
        after.better_than(&before).then_some((masked, other))
    };
    if let Some(found) = attempt(&spans) {
        return Some(found);
    }
    // one of the names is something else: the macros one name at a time, a few
    let mut names: Vec<&str> = spans.iter().filter_map(|s| s.macro_name.as_deref()).collect();
    names.sort_unstable();
    names.dedup();
    let mut kept: Vec<AttributeSpan> = Vec::new();
    let mut best = None;
    for name in names.into_iter().take(16) {
        let mut tried = kept.clone();
        tried.extend(spans.iter().filter(|s| s.macro_name.as_deref() == Some(name)).cloned());
        if let Some(found) = attempt(&tried) {
            kept = tried;
            best = Some(found);
        }
    }
    best
}

/// whether the body `n` of a function ends at the brace that closes it in the text (literals, comments and
/// directives skipped): an error inside did not move the end of the function, and what is written in it belongs to it.
pub fn body_ends_at_its_brace(n: Node, source: &[u8]) -> bool {
    let (start, end) = (n.start_byte(), n.end_byte());
    if source.get(start) != Some(&b'{') || end <= start || source.get(end - 1) != Some(&b'}') {
        return false;
    }
    let mut depth = 0i32;
    for (from, _, kind) in significant_tokens(&source[start..end]) {
        match kind {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return start + from == end - 1;
                }
            }
            _ => {}
        }
    }
    false
}

/// a name an attribute macro may have: upper case, or reserved to the implementation and its headers
/// (`__attribute_cold__`, `__must_check`), the words of the compilers aside.
fn attribute_name(word: &str) -> bool {
    const COMPILER: &[&str] = &[
        "__attribute__", "__attribute", "__declspec", "__extension__", "__inline", "__inline__", "__forceinline", "__const", "__const__", "__restrict",
        "__restrict__", "__volatile", "__volatile__", "__signed", "__signed__", "__typeof", "__typeof__", "__asm", "__asm__", "__int128", "__int8", "__int16",
        "__int32", "__int64", "__thread", "__cdecl", "__stdcall", "__fastcall", "__vectorcall", "__thiscall", "__label__", "__alignof__", "__auto_type",
    ];
    macro_convention(word) || word.len() > 3 && word.starts_with("__") && word[2..].starts_with(|c: char| c.is_ascii_lowercase()) && !COMPILER.contains(&word)
        && !word.starts_with("__builtin_")
}

/// the other places a macro of another file stands in without being a type, a function or a value: alone
/// on its line between declarations, statements or `case` labels (`__BEGIN_DECLS`, `__attribute_fallthrough__`), after the `*` of a
/// pointer (`T* RESTRICT p`), between the type and the name of a function (`BOOL WINAPI f(…)`). The end of what it covers.
fn attribute_name_elsewhere(source: &str, tokens: &[(usize, usize, u8)], k: usize) -> Option<usize> {
    const TAGS: &[&str] = &["struct", "enum", "union", "class", "return", "else", "case", "goto", "do", "sizeof", "typedef", "static", "extern", "inline", "const", "volatile", "register"];
    let word = |k: usize| &source[tokens[k].0..tokens[k].1];
    if k == 0 || tokens[k].2 != b'a' || !attribute_name(word(k)) {
        return None;
    }
    let (previous, next) = (tokens[k - 1], *tokens.get(k + 1)?);
    if previous.2 == b'*' && next.2 == b'a' && !macro_convention(word(k + 1)) {
        return Some(tokens[k].1);
    }
    if previous.2 == b'a' && !TAGS.contains(&word(k - 1)) && next.2 == b'a' && tokens.get(k + 2).is_some_and(|t| t.2 == b'(') {
        return Some(tokens[k].1);
    }
    let newline = |from: usize, to: usize| source.as_bytes()[from..to].contains(&b'\n');
    if matches!(previous.2, b';' | b'}' | b'#') && newline(previous.1, tokens[k].0) {
        if newline(tokens[k].1, next.0) && (matches!(next.2, b'#' | b'}') || next.2 == b'a' && matches!(word(k + 1), "case" | "default" | "typedef" | "struct" | "extern" | "static")) {
            return Some(tokens[k].1);
        }
    }
    None
}

fn leading_macros(source: &str) -> Vec<AttributeSpan> {
    const STORAGE: &[&str] = &["static", "extern", "inline", "__inline", "__inline__", "const", "volatile", "register", "typedef", "restrict", "_Noreturn", "auto"];
    let b = source.as_bytes();
    let tokens = significant_tokens(b);
    let word = |k: usize| &source[tokens[k].0..tokens[k].1];
    let mut out = Vec::new();
    // the braces of functions, initializers and types: a declaration starts at file scope, in `extern "C" {` or in a type
    let mut k = 0;
    while k < tokens.len() {
        let starts = k == 0 || matches!(tokens[k - 1].2, b';' | b'}' | b'{' | b'#');
        let parameter = k > 1 && (tokens[k - 1].2 == b',' || tokens[k - 1].2 == b'(' && tokens[k - 2].2 == b'a');
        if let Some(end) = attribute_name_elsewhere(source, &tokens, k) {
            out.push(AttributeSpan { start: tokens[k].0, end, items: Vec::new(), macro_name: Some(word(k).to_owned()), conditional: false, engine_blank: true });
            while k < tokens.len() && tokens[k].0 < end {
                k += 1;
            }
            continue;
        }
        // (`static NAME int f(…)`: also after the storage words)
        let mut j = k;
        while starts && j < tokens.len() && tokens[j].2 == b'a' && STORAGE.contains(&word(j)) {
            j += 1;
        }
        if !(starts || parameter) || j >= tokens.len() || tokens[j].2 != b'a' || !attribute_name(word(j)) {
            k += 1;
            continue;
        }
        let mut run: Vec<(usize, usize, String)> = Vec::new();
        while j < tokens.len() && tokens[j].2 == b'a' && (attribute_name(word(j)) || !run.is_empty() && STORAGE.contains(&word(j))) {
            if STORAGE.contains(&word(j)) {
                j += 1;
                continue;
            }
            let (start, mut end, name) = (tokens[j].0, tokens[j].1, word(j).to_owned());
            j += 1;
            if j < tokens.len() && tokens[j].2 == b'(' {
                let Some(close) = balanced(b, tokens[j].0, b'(', b')') else { break };
                end = close;
                while j < tokens.len() && tokens[j].0 < close {
                    j += 1;
                }
            }
            run.push((start, end, name));
        }
        // what follows: a type and a name
        let mut words = 0;
        let mut m = j;
        while m < tokens.len() && (tokens[m].2 == b'a' || words > 0 && tokens[m].2 == b'*') {
            if tokens[m].2 == b'a' && !STORAGE.contains(&word(m)) {
                words += 1;
            }
            m += 1;
        }
        let closed = m < tokens.len() && if parameter { matches!(tokens[m].2, b',' | b')' | b'[') } else { matches!(tokens[m].2, b'(' | b';' | b'=' | b'[' | b'{' | b',') };
        // (`PRIVATE FILE *f(…)`: the last name is the type)
        let typed = !(words >= 2 && closed) && run.len() > 1 && !parameter && {
            let mut m = j;
            while m < tokens.len() && tokens[m].2 == b'*' {
                m += 1;
            }
            m + 1 < tokens.len() && tokens[m].2 == b'a' && matches!(tokens[m + 1].2, b'(' | b';' | b'=' | b'[') && !source[run[run.len() - 1].0..run[run.len() - 1].1].contains('(')
        };
        if typed {
            run.pop();
        }
        if words >= 2 && closed || typed {
            for (start, end, name) in run {
                out.push(AttributeSpan { start, end, items: Vec::new(), macro_name: Some(name), conditional: false, engine_blank: true });
            }
        }
        k = j.max(k + 1);
    }
    out
}

/// `masked` with the identifiers that follow the macro naming convention (upper case, digits and `_`, at least two
/// characters with a letter, not followed by `(`) blanked: macros of other files (`JL_DLLEXPORT`,
/// `FC_ATTRIBUTE_VISIBILITY_EXPORT`, `JL_MAYBE_UNROOTED`) that the per-file parse cannot expand. Literals,
/// comments and preprocessor lines are left as they are.
fn mask_macro_names(masked: &[u8]) -> Vec<u8> {
    let mut out = masked.to_vec();
    let n = masked.len();
    let mut i = 0;
    let mut line_start = true;
    while i < n {
        let c = masked[i];
        if c == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if line_start && c == b'#' {
            while i < n && !(masked[i] == b'\n' && masked[i - 1] != b'\\') {
                i += 1;
            }
            continue;
        }
        if masked[i..].starts_with(b"//") || masked[i..].starts_with(b"/*") {
            i = comment_end(masked, i);
            continue;
        }
        line_start = false;
        if c == b'"' || c == b'\'' {
            i = skip_quoted(masked, i);
            continue;
        }
        if c.is_ascii_digit() {
            while i < n && (is_ident(masked[i]) || masked[i] == b'.') {
                i += 1;
            }
            continue;
        }
        if is_ident_start(c) {
            let j = ident_end(masked, i);
            let word = &masked[i..j];
            let convention = word.len() >= 2
                && word.iter().any(|c| c.is_ascii_uppercase())
                && word.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_');
            let call = masked.get(skip_ws(masked, j)) == Some(&b'(');
            if convention && !call {
                for k in i..j {
                    out[k] = b' ';
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

const DECLARATION_KINDS: &[&str] = &[
    "declaration",
    "field_declaration",
    "function_definition",
    "type_definition",
    "parameter_declaration",
    "method_declaration",
    "method_definition",
    "property_declaration",
    "enumerator",
    "alias_declaration",
];

/// The classification of the attribute at `start` is uncertain when an error node lies on its path to the root, or
/// the declaration it belongs to holds one.
fn uncertain(start: Node) -> bool {
    let mut n = Some(start);
    while let Some(x) = n {
        if x.parent().is_none() {
            return false;
        }
        if x.is_error() {
            return true;
        }
        if DECLARATION_KINDS.contains(&x.kind()) {
            return x.has_error();
        }
        n = x.parent();
    }
    false
}

/// The identifier the attribute at `start` directly follows (whitespace and blanks between), if any.
fn identifier_before(masked: &[u8], start: usize) -> Option<String> {
    let before = &masked[..start];
    let end = before.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(0, |p| p + 1);
    let begin = before[..end].iter().rposition(|c| !is_ident(*c)).map_or(0, |p| p + 1);
    (begin < end && is_ident_start(before[begin])).then(|| String::from_utf8_lossy(&before[begin..end]).into_owned())
}

/// The uses of the attributes of `spans` (from `scan(source)`), classified on the blanked parse of `source`.
/// (traced in the spec): a classification made through a syntax error (macros of other files the per-file
/// parse cannot expand) is redone on the parse with macro-convention names blanked too; if that is still uncertain, a
/// file-scope declaration is named by the identifier the attribute follows (`declaration:<name>`).
fn classify_all(source: &str, scanned: &Scanned, language: &Language) -> (Vec<Use>, Vec<SiteUse>) {
    let spans = &scanned.spans;
    let masked = mask(source, spans);
    let mut parser = Parser::new();
    if parser.set_language(language).is_err() {
        return (Vec::new(), Vec::new());
    }
    let Some(tree) = parser.parse(&masked, None) else { return (Vec::new(), Vec::new()) };
    let root = tree.root_node();
    // the second parse, only when the first has errors
    let second = root.has_error().then(|| {
        let text = mask_macro_names(&masked);
        let tree = parser.parse(&text, None);
        (text, tree)
    });
    let mut out = Vec::new();
    for span in spans.iter().filter(|s| !s.items.is_empty()) {
        let Some(start) = anchor(root, &masked, span.start, span.end) else { continue };
        let mut targets = classify(start, &masked);
        let mut doubtful = uncertain(start);
        if doubtful {
            if let Some((text, Some(tree))) = &second {
                if let Some(other) = anchor(tree.root_node(), text, span.start, span.end) {
                    if !uncertain(other) {
                        let found = classify(other, text);
                        if !found.is_empty() {
                            targets = found;
                            doubtful = false;
                        }
                    }
                }
            }
        }
        // outside any function, a statement (or, through a syntax error, a variable) is a file-scope declaration the
        // grammar does not read (`extern __typeof (f) f __attribute__((alias("g"))) MACRO;`): named by the
        // identifier the attribute follows
        for t in targets.iter_mut().filter(|t| {
            t.0 == Owner::File && (t.1 == "statement" || (doubtful && t.1.starts_with("variable:")))
        }) {
            t.1 = match identifier_before(&masked, span.start) {
                Some(name) => format!("declaration:{name}"),
                None if t.1 == "statement" => "declaration".to_owned(),
                None => continue,
            };
        }
        let mut seen = HashSet::new();
        targets.retain(|t| seen.insert(t.clone()));
        for (owner, element) in targets {
            for item in &span.items {
                out.push(Use {
                    owner: owner.clone(),
                    element: element.clone(),
                    item: item.clone(),
                    macro_name: span.macro_name.clone(),
                    conditional: span.conditional,
                });
            }
        }
    }
    let sites = classify_sites(scanned, root, &masked, &mut parser);
    (out, sites)
}

/// Node kinds whose content is an expression: an identifier there is never in an attribute position.
const EXPRESSION_KINDS: &[&str] = &[
    "argument_list",
    "initializer_list",
    "initializer_pair",
    "return_statement",
    "expression_statement",
    "condition_clause",
    "parenthesized_expression",
    "binary_expression",
    "unary_expression",
    "update_expression",
    "assignment_expression",
    "subscript_expression",
    "field_expression",
    "conditional_expression",
    "cast_expression",
    "sizeof_expression",
    "alignof_expression",
    "offsetof_expression",
    "template_argument_list",
    "bitfield_clause",
    "comma_expression",
    "pointer_expression",
    "compound_literal_expression",
    "static_assert_declaration",
    "message_expression",
    "lambda_expression",
    "new_expression",
    "delete_expression",
];

/// Fields holding an expression (initializer, enumerator value, array size, default argument, case value).
const EXPRESSION_FIELDS: &[&str] = &["value", "size", "default_value", "condition"];

/// the identifier `leaf` of the parse with its attributes blanked is not where an attribute macro can stand:
/// inside an expression, or the type or declared name of a declaration the grammar reads without error
/// (`FILE *f;`, `UINT32 n;`).
fn not_attribute_position(leaf: Node) -> bool {
    let mut from = leaf;
    let mut p = leaf.parent();
    while let Some(x) = p {
        if EXPRESSION_KINDS.contains(&x.kind()) {
            return true;
        }
        if EXPRESSION_FIELDS.iter().any(|f| x.child_by_field_name(f).is_some_and(|v| v.id() == from.id())) {
            return true;
        }
        if x.kind() == "ERROR" || x.kind() == "translation_unit" || x.kind() == "compound_statement" {
            return false;
        }
        if DECLARATION_KINDS.contains(&x.kind()) {
            // a parameter whose list holds the error (`int k(MAYBE int x)`: `MAYBE` read as the type) is uncertain too
            if x.has_error() || x.parent().is_some_and(|p| p.kind() == "parameter_list" && p.has_error()) {
                return false;
            }
            let typed = x.child_by_field_name("type").is_some_and(|t| t.start_byte() <= leaf.start_byte() && leaf.end_byte() <= t.end_byte());
            let named = {
                let mut c = x.walk();
                let found = x.children_by_field_name("declarator", &mut c).any(|d| declarator_name(d).is_some_and(|n| n.id() == leaf.id()));
                found
            };
            return typed || named;
        }
        from = x;
        p = x.parent();
    }
    false
}

/// identifiers the grammar could not place (a direct child of an `ERROR` node, or the type of a declaration
/// with errors) outside function bodies: candidate sites of lower-case attribute macros of other files
/// (`ossl_noreturn void die(void);`).
fn error_identifiers(root: Node, b: &[u8], out: &mut Vec<(usize, usize, String)>) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "compound_statement" {
            continue;
        }
        if matches!(n.kind(), "identifier" | "type_identifier") {
            let parent = n.parent();
            let placed = parent.is_some_and(|p| {
                p.kind() == "ERROR"
                    || (DECLARATION_KINDS.contains(&p.kind())
                        && p.has_error()
                        && p.child_by_field_name("type").is_some_and(|t| t.id() == n.id()))
            });
            if placed {
                out.push((n.start_byte(), n.end_byte(), node_text(n, b)));
            }
            continue;
        }
        let mut cursor = n.walk();
        let children: Vec<Node> = n.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
}

/// owner and element of each candidate site, classified on the parse with the macro-convention names and the
/// sites themselves blanked (as for attributes through errors).
fn classify_sites(scanned: &Scanned, root: Node, masked: &[u8], parser: &mut Parser) -> Vec<SiteUse> {
    let local: HashSet<&str> = scanned
        .definitions
        .iter()
        .map(|d| d.name.as_str())
        .chain(scanned.other_macros.iter().map(String::as_str))
        .collect();
    let mut accepted: Vec<SiteCandidate> = Vec::new();
    for site in &scanned.sites {
        let Some(leaf) = root.descendant_for_byte_range(site.start, site.start + site.name.len()) else { continue };
        if not_attribute_position(leaf) {
            continue;
        }
        accepted.push(site.clone());
    }
    // lower-case candidates where the grammar still fails once the macro-convention names are blanked
    let mut lower = Vec::new();
    if root.has_error() {
        let plain = mask_macro_names(masked);
        if let Some(tree) = parser.parse(&plain, None) {
            error_identifiers(tree.root_node(), &plain, &mut lower);
        }
    }
    for (start, end, name) in lower {
        if macro_convention(&name)
            || local.contains(name.as_str())
            || RESERVED.contains(&name.as_str())
            || MACRO_KEYWORDS.contains(&name.as_str())
            || accepted.iter().any(|a| a.start == start)
        {
            continue;
        }
        accepted.push(SiteCandidate { start, end, name, args: None });
    }
    if accepted.is_empty() {
        return Vec::new();
    }
    accepted.sort_by_key(|a| a.start);
    let mut text = mask_macro_names(masked);
    for a in &accepted {
        for c in &mut text[a.start..a.end] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    }
    let Some(tree) = parser.parse(&text, None) else { return Vec::new() };
    let mut out = Vec::new();
    for a in accepted {
        let Some(start) = anchor(tree.root_node(), &text, a.start, a.end) else { continue };
        let mut targets = classify(start, &text);
        let doubtful = uncertain(start);
        for t in targets.iter_mut().filter(|t| {
            t.0 == Owner::File && (t.1 == "statement" || (doubtful && t.1.starts_with("variable:")))
        }) {
            t.1 = match identifier_before(&text, a.start) {
                Some(name) => format!("declaration:{name}"),
                None if t.1 == "statement" => "declaration".to_owned(),
                None => continue,
            };
        }
        let mut seen = HashSet::new();
        targets.retain(|t| seen.insert(t.clone()));
        for (owner, element) in targets {
            out.push(SiteUse { owner, element, name: a.name.clone(), args: a.args.clone() });
        }
    }
    out
}

fn leaf(name: &str) -> &str {
    let name = name.rsplit("::").next().unwrap_or(name);
    name.split('<').next().unwrap_or(name).trim()
}

/// Every node the file contains (Contains edges from the file node, transitively).
fn contained(graph: &CodeGraph, file_id: NodeId) -> Vec<NodeId> {
    let mut seen = HashSet::from([file_id]);
    let mut queue = VecDeque::from([file_id]);
    let mut out = Vec::new();
    while let Some(id) = queue.pop_front() {
        let Ok(children) = graph.get_neighbors_by_edge_type(id, Direction::Outgoing, EdgeType::Contains) else { continue };
        let mut children = children;
        children.sort();
        for child in children {
            if seen.insert(child) {
                out.push(child);
                queue.push_back(child);
            }
        }
    }
    out
}

/// The node of the owner: among `candidates` of the owner's kind, those whose lines hold the name line and end by the
/// owner's last line; the one of that name (leaf), else the only one; the smallest span first.
fn owner_node(graph: &CodeGraph, candidates: &[NodeId], owner: &Owner) -> Option<NodeId> {
    let (types, name_line, last, name): (&[NodeType], usize, usize, Option<&str>) = match owner {
        Owner::Function { name_line, end_line, name } => (&[NodeType::Function], *name_line, *end_line, name.as_deref()),
        Owner::Type { name_line, end_line, name } => {
            (&[NodeType::Class, NodeType::Interface], *name_line, *end_line, name.as_deref())
        }
        Owner::Alias { name_line, end_line, name } => (&[NodeType::Type], *name_line, *end_line, Some(name.as_str())),
        Owner::File => return None,
    };
    let mut fits: Vec<(i64, NodeId, bool)> = Vec::new();
    for id in candidates {
        let Ok(node) = graph.get_node(*id) else { continue };
        if !types.contains(&node.node_type) {
            continue;
        }
        let (Some(start), end) = (node.properties.get_int("line_start"), node.properties.get_int("line_end")) else { continue };
        let end = end.unwrap_or(start);
        if !(start as usize <= name_line && name_line <= end as usize && end as usize <= last) {
            continue;
        }
        let named = match (name, node.properties.get_string("name")) {
            (Some(want), Some(have)) => leaf(have) == leaf(want),
            _ => false,
        };
        fits.push((end - start, *id, named));
    }
    let named: Vec<_> = fits.iter().filter(|f| f.2).collect();
    if let Some(best) = named.iter().min_by_key(|f| (f.0, f.1)) {
        return Some(best.1);
    }
    if name.is_some() && fits.len() > 1 {
        return None;
    }
    fits.iter().min_by_key(|f| (f.0, f.1)).map(|f| f.1)
}

/// The element of a use whose owner has no node in the graph, kept on the file: `<kind>:<name>` for the owner itself,
/// `<kind>:<name>/<element>` for a part of it.
fn file_element(owner: &Owner, element: &str) -> String {
    let (kind, name) = match owner {
        Owner::Function { name, .. } => ("function", name.clone().unwrap_or_default()),
        Owner::Type { name, .. } => ("type", name.clone().unwrap_or_default()),
        Owner::Alias { name, .. } => ("type", name.clone()),
        Owner::File => return element.to_owned(),
    };
    if matches!(element, "function" | "method" | "type") {
        format!("{kind}:{name}")
    } else {
        format!("{kind}:{name}/{element}")
    }
}

/// the JSON of a definition of `cfamily_attribute_macros`.
fn definition_json(d: &MacroDefinition) -> serde_json::Value {
    let mut v = serde_json::json!({"name": d.name});
    if let Some(p) = &d.parameters {
        v["parameters"] = serde_json::json!(p);
    }
    match &d.kind {
        MacroKind::Attribute { items, refs, keywords } => {
            v["items"] = serde_json::Value::Array(items.iter().map(item_json).collect());
            if !refs.is_empty() {
                v["refs"] = serde_json::Value::Array(
                    refs.iter()
                        .map(|r| match &r.args {
                            Some(a) => serde_json::json!({"name": r.name, "args": a}),
                            None => serde_json::json!({"name": r.name}),
                        })
                        .collect(),
                );
            }
            if *keywords {
                v["keywords"] = serde_json::Value::Bool(true);
            }
        }
        MacroKind::Empty => v["empty"] = serde_json::Value::Bool(true),
        MacroKind::Other => v["other"] = serde_json::Value::Bool(true),
    }
    if d.conditional {
        v["conditional"] = serde_json::Value::Bool(true);
    }
    v
}

fn item_json(i: &AttributeItem) -> serde_json::Value {
    match &i.value {
        Some(value) => serde_json::json!({"name": i.name, "value": value}),
        None => serde_json::json!({"name": i.name}),
    }
}

/// a definition of `cfamily_attribute_macros` back from its JSON.
pub fn definition_from_json(v: &serde_json::Value) -> Option<MacroDefinition> {
    let name = v["name"].as_str()?.to_owned();
    let strings = |x: &serde_json::Value| -> Option<Vec<String>> {
        x.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
    };
    let parameters = strings(&v["parameters"]);
    let kind = if v["empty"].as_bool() == Some(true) {
        MacroKind::Empty
    } else if v["other"].as_bool() == Some(true) {
        MacroKind::Other
    } else {
        let items = v["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|i| {
                        Some(AttributeItem { name: i["name"].as_str()?.to_owned(), value: i["value"].as_str().map(str::to_owned) })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let refs = v["refs"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| Some(MacroReference { name: r["name"].as_str()?.to_owned(), args: strings(&r["args"]) }))
                    .collect()
            })
            .unwrap_or_default();
        MacroKind::Attribute { items, refs, keywords: v["keywords"].as_bool() == Some(true) }
    };
    Some(MacroDefinition { name, parameters, kind, conditional: v["conditional"].as_bool() == Some(true) })
}

/// Properties the per-file pass writes.
pub const MACROS_PROPERTY: &str = "cfamily_attribute_macros";
pub const OTHER_MACROS_PROPERTY: &str = "cfamily_other_macros";
pub const SITES_PROPERTY: &str = "cfamily_attribute_macro_sites";

/// Appends `list` to the JSON list property `key` of node `id` (entries already there kept once).
fn append_list(graph: &mut CodeGraph, id: NodeId, key: &str, list: Vec<serde_json::Value>) -> usize {
    let Ok(node) = graph.get_node(id) else { return 0 };
    let mut props: PropertyMap = node.properties.clone();
    let mut list = list;
    if let Some(existing) = props.get_string(key) {
        let mut old: Vec<serde_json::Value> = serde_json::from_str(existing).unwrap_or_default();
        old.retain(|v| !list.contains(v));
        old.append(&mut list);
        list = old;
    }
    let written = list.len();
    props.insert(key, serde_json::Value::Array(list).to_string());
    let _ = graph.update_node_properties(id, props);
    written
}

/// scan `source`, classify its attributes with the grammar `language` and write
/// them as `annotation_uses` (`[{element, annotation, value?, macro?, conditional?}]`, source order) on the nodes
/// `file_id` contains (or on the file node itself). also the file's attribute-macro definitions and the
/// candidate sites of macros of other files. Returns the number of uses written.
pub fn annotate(graph: &mut CodeGraph, file_id: NodeId, source: &str, language: &Language) -> usize {
    let scanned = scan_all(source);
    // the definitions an includer may expand
    let mut file_props: Option<PropertyMap> = None;
    if !scanned.definitions.is_empty() || !scanned.other_macros.is_empty() {
        if let Ok(node) = graph.get_node(file_id) {
            let mut props = node.properties.clone();
            if !scanned.definitions.is_empty() {
                props.insert(
                    MACROS_PROPERTY,
                    serde_json::Value::Array(scanned.definitions.iter().map(definition_json).collect()).to_string(),
                );
            }
            if !scanned.other_macros.is_empty() {
                props.insert(OTHER_MACROS_PROPERTY, serde_json::json!(scanned.other_macros).to_string());
            }
            file_props = Some(props);
        }
    }
    if let Some(props) = file_props {
        let _ = graph.update_node_properties(file_id, props);
    }
    if scanned.spans.iter().all(|s| s.items.is_empty()) && scanned.sites.is_empty() {
        return 0;
    }
    let (uses, sites) = classify_all(source, &scanned, language);
    let candidates = contained(graph, file_id);
    let mut by_node: Vec<(NodeId, Vec<serde_json::Value>)> = Vec::new();
    for u in uses {
        let (id, element) = match owner_node(graph, &candidates, &u.owner) {
            Some(id) => (id, u.element.clone()),
            None => (file_id, file_element(&u.owner, &u.element)),
        };
        let mut value = serde_json::json!({"element": element, "annotation": u.item.name});
        if let Some(v) = &u.item.value {
            value["value"] = serde_json::Value::String(v.clone());
        }
        if let Some(m) = &u.macro_name {
            value["macro"] = serde_json::Value::String(m.clone());
        }
        if u.conditional {
            value["conditional"] = serde_json::Value::Bool(true);
        }
        match by_node.iter_mut().find(|(n, _)| *n == id) {
            Some((_, list)) => {
                if !list.contains(&value) {
                    list.push(value)
                }
            }
            None => by_node.push((id, vec![value])),
        }
    }
    let mut written = 0;
    for (id, list) in by_node {
        written += append_list(graph, id, "annotation_uses", list);
    }
    let mut site_nodes: Vec<(NodeId, Vec<serde_json::Value>)> = Vec::new();
    for s in sites {
        let (id, element) = match owner_node(graph, &candidates, &s.owner) {
            Some(id) => (id, s.element.clone()),
            None => (file_id, file_element(&s.owner, &s.element)),
        };
        let mut value = serde_json::json!({"element": element, "macro": s.name});
        if let Some(a) = &s.args {
            value["args"] = serde_json::json!(a);
        }
        match site_nodes.iter_mut().find(|(n, _)| *n == id) {
            Some((_, list)) => {
                if !list.contains(&value) {
                    list.push(value)
                }
            }
            None => site_nodes.push((id, vec![value])),
        }
    }
    for (id, list) in site_nodes {
        append_list(graph, id, SITES_PROPERTY, list);
    }
    written
}

/// an `ERROR` holding one identifier only, the
/// grammar's reading of a calling-convention or export macro it does not know (`WINAPI`, `CALLBACK`, `JL_DLLEXPORT`)
/// between the declaration specifiers and the declarator of a declaration or definition, or before the name of a
/// qualified declarator.
pub fn convention_macro(e: Node) -> bool {
    let Some(parent) = e.parent() else { return false };
    let mut c = e.walk();
    let named: Vec<Node> = e.named_children(&mut c).collect();
    let [identifier] = named[..] else { return false };
    identifier.kind() == "identifier"
        && e.start_byte() == identifier.start_byte()
        && e.end_byte() == identifier.end_byte()
        && match parent.kind() {
            "field_declaration" | "function_definition" | "declaration" => {
                e.next_named_sibling().is_some_and(|d| d.kind() == "function_declarator")
            }
            "qualified_identifier" => parent.child_by_field_name("name").is_some_and(|n| n.start_byte() >= e.end_byte()),
            _ => false,
        }
}

/// Every parse error under `n` (outside the node `skip`) is a calling-convention or export macro
/// ([`convention_macro`]); no missing node.
pub fn only_convention_macros(n: Node, skip: Option<usize>) -> bool {
    if Some(n.id()) == skip || !n.has_error() {
        return true;
    }
    if n.is_missing() {
        return false;
    }
    if n.is_error() {
        return convention_macro(n);
    }
    let mut c = n.walk();
    let children: Vec<Node> = n.children(&mut c).collect();
    children.into_iter().all(|x| only_convention_macros(x, skip))
}

/// a function definition with a clean body whose only errors are convention or export
/// macros of its header.
pub fn macro_header(definition: Node) -> bool {
    definition.has_error()
        && definition.child_by_field_name("body").is_some_and(|b| !b.has_error())
        && only_convention_macros(definition, definition.child_by_field_name("body").map(|b| b.id()))
}

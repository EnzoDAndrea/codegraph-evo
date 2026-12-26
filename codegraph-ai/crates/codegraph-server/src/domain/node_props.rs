// Modified by Enzo D'Andrea <dandreaenzo@gmail.com>: Adds a location-order sort helper, callee-name simplification,
//   case-insensitive language checks and name matching helpers, and makes is_test_path crate-visible.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Typed property accessors for graph nodes.
//!
//! These functions eliminate scattered get_int/get_string fallback chains
//! by providing a single canonical accessor for each property.
//!
use codegraph::{Node, NodeId, PropertyMap};

// Line accessors (from Node)

/// Get the start line of a node. Tries line_start then start_line. Returns 0 if absent.
pub(crate) fn line_start(node: &Node) -> u32 {
    line_start_from_props(&node.properties)
}

/// Get the end line of a node. Tries line_end then end_line. Returns 0 if absent.
pub(crate) fn line_end(node: &Node) -> u32 {
    line_end_from_props(&node.properties)
}

/// Optional variant — returns None when neither key is present.
#[allow(dead_code)]
pub(crate) fn line_start_opt(node: &Node) -> Option<u32> {
    line_start_opt_from_props(&node.properties)
}

/// Optional variant — returns None when neither key is present.
#[allow(dead_code)]
pub(crate) fn line_end_opt(node: &Node) -> Option<u32> {
    line_end_opt_from_props(&node.properties)
}

/// nodes by file, line and identifier, the order of an answer that has no score of its own.
pub(crate) fn in_location_order<'a>(nodes: impl IntoIterator<Item = (NodeId, &'a Node)>) -> Vec<(NodeId, &'a Node)> {
    let mut keyed: Vec<_> = nodes.into_iter().map(|(id, node)| ((path(node), line_start(node), id), node)).collect();
    keyed.sort_unstable_by_key(|(key, _)| *key);
    keyed.into_iter().map(|((_, _, id), node)| (id, node)).collect()
}

// Line accessors (from PropertyMap — for callers without a Node)

pub(crate) fn line_start_from_props(props: &PropertyMap) -> u32 {
    props
        .get_int("line_start")
        .or_else(|| props.get_int("start_line"))
        .unwrap_or(0) as u32
}

pub(crate) fn line_end_from_props(props: &PropertyMap) -> u32 {
    props
        .get_int("line_end")
        .or_else(|| props.get_int("end_line"))
        .unwrap_or(0) as u32
}

pub(crate) fn line_start_opt_from_props(props: &PropertyMap) -> Option<u32> {
    props
        .get_int("line_start")
        .or_else(|| props.get_int("start_line"))
        .map(|v| v as u32)
}

pub(crate) fn line_end_opt_from_props(props: &PropertyMap) -> Option<u32> {
    props
        .get_int("line_end")
        .or_else(|| props.get_int("end_line"))
        .map(|v| v as u32)
}

pub(crate) fn col_start_from_props(props: &PropertyMap) -> u32 {
    props
        .get_int("col_start")
        .or_else(|| props.get_int("start_col"))
        .unwrap_or(0) as u32
}

pub(crate) fn col_end_from_props(props: &PropertyMap) -> u32 {
    props
        .get_int("col_end")
        .or_else(|| props.get_int("end_col"))
        .unwrap_or(10000) as u32
}

// String property accessors

/// Get the node name. Returns "" when absent.
pub(crate) fn name(node: &Node) -> &str {
    node.properties.get_string("name").unwrap_or("")
}

/// Get the node file path. Returns "" when absent.
pub(crate) fn path(node: &Node) -> &str {
    node.properties.get_string("path").unwrap_or("")
}

/// Get the node visibility string. Returns "public" when absent.
#[allow(dead_code)]
pub(crate) fn visibility(node: &Node) -> &str {
    node.properties.get_string("visibility").unwrap_or("public")
}

/// Get the node language. Returns "" when absent.
pub(crate) fn language(node: &Node) -> &str {
    node.properties.get_string("language").unwrap_or("")
}

// Boolean property accessors

/// Whether the node is public/exported.
/// Checks is_public, then exported, then falls back to visibility string.
pub(crate) fn is_public(node: &Node) -> bool {
    node.properties
        .get_bool("is_public")
        .or_else(|| node.properties.get_bool("exported"))
        .unwrap_or_else(|| matches!(visibility(node), "public" | "pub"))
}

/// Whether the node is a test function, as recorded at index time from the
/// language's test marker (`#[test]`/`#[cfg(test)]`, `@Test`, etc.). This is
/// the structural signal; callers should prefer it over name heuristics, which
/// miss idiomatic test names (Rust `#[cfg(test)] mod tests { fn descriptive() }`).
pub(crate) fn is_test(node: &Node) -> bool {
    node.properties.get_bool("is_test").unwrap_or(false)
}

/// Whether a caller node looks like test code: the structural [`is_test`]
/// marker, or a name/path heuristic for languages that don't record it. Shared
/// by CodeLens per-symbol stats and PR-review coverage so the two classify
/// callers identically and can't silently diverge.
pub(crate) fn is_test_like(node: &Node) -> bool {
    if is_test(node) {
        return true;
    }
    if is_test_name(name(node)) {
        return true;
    }
    is_test_path(node.properties.get_string("path").unwrap_or(""))
}

/// Name heuristic for test functions: `test_foo` or `foo_test`. Anchored to the
/// ends of the name because a substring match would also claim `run_tests`,
/// `setup_test_env` and other harness helpers, which are production code that
/// happens to drive tests - and dropping those from the lens is a silent loss.
fn is_test_name(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("test_") || name.ends_with("_test")
}

/// Path heuristic for test files: a `tests` directory component, a `test_`
/// prefix, or a file name following one of the suffix conventions the supported
/// languages use. Rust and Python put the marker in front (`test_foo.py`); Go,
/// JavaScript, Ruby and Java put it behind (`foo_test.go`, `foo.test.ts`,
/// `foo_spec.rb`, `FooTest.java`), and recognising only the prefix classified
/// every Go and Java test as a production caller.
///
/// Separators are normalised first because node paths are stored with the
/// indexing host's native separator, so a Windows `tests\foo.rs` would
/// otherwise never match.
pub(crate) fn is_test_path(path: &str) -> bool {
    let path = path.replace('\\', "/");
    if path.starts_with("tests/")
        || path.starts_with("test_")
        || path.contains("/tests/")
        || path.contains("/test_")
    {
        return true;
    }

    let file = path.rsplit('/').next().unwrap_or("");
    // Anchored on the separator before the extension so `contest.rs` and
    // `manifest.go` stay production code.
    if ["_test.", ".test.", "_spec.", ".spec."]
        .iter()
        .any(|marker| file.contains(marker))
    {
        return true;
    }
    // Case-sensitive, and on the stem only: `Test`/`Tests` is the Java and C#
    // convention, while a lowercase match would claim `latest.rs`.
    let stem = file.split('.').next().unwrap_or("");
    stem.ends_with("Test") || stem.ends_with("Tests")
}


/// simple name of a callee or symbol name, for the name-compatible candidates of callers and
/// impact: balanced template arguments `<…>` removed (C++ `f<Char>`), then the last segment after `.`, `:` or `/`
/// (Clojure `alias/f`). A name that would become empty (`/`, `<file-init>`) or has unbalanced brackets
/// (`operator<`) is kept as written.
pub(crate) fn simple_callee_name(name: &str) -> String {
    let mut plain = String::with_capacity(name.len());
    let mut depth = 0usize;
    for c in name.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    let base = if depth == 0 && !plain.is_empty() { plain.as_str() } else { name };
    // `->` (PHP `$o->f`, Perl `Pkg->f`) and `\` (PHP namespaces) are separators too
    let base = base.replace("->", ".");
    match base.rsplit(['.', ':', '/', '\\']).next() {
        Some(last) if !last.is_empty() => last.to_owned(),
        _ => name.to_owned(),
    }
}

/// languages whose callable names are case-insensitive (Fortran, COBOL; PHP functions and
/// methods). Name comparisons of callers and impact fold case only when both sides are of one of these languages.
pub(crate) fn is_case_insensitive_language(language: &str) -> bool {
    matches!(language, "fortran" | "cobol" | "php")
}

/// whether two simple names match, folding ASCII case only when `fold`.
pub(crate) fn simple_names_match(a: &str, b: &str, fold: bool) -> bool {
    a == b || (fold && a.eq_ignore_ascii_case(b))
}

/// whether the raw `unresolved_call_sites` JSON of a node may hold a site whose
/// callee has the simple name `simple`. Exact only for names of ASCII `[A-Za-z0-9_$]`, which no JSON
/// serializer escapes; any other name (or an empty one) always needs the full parse.
pub(crate) fn sites_may_name(raw: &str, simple: &str) -> bool {
    simple.is_empty()
        || !simple.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        || raw.contains(simple)
}

/// [`sites_may_name`], ignoring ASCII case when `fold`.
pub(crate) fn sites_may_name_folded(raw: &str, simple: &str, fold: bool) -> bool {
    if !fold {
        return sites_may_name(raw, simple);
    }
    sites_may_name(&raw.to_ascii_lowercase(), &simple.to_ascii_lowercase())
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! annotation macros the grammar cannot read, blanked with spaces of the same length (offsets,
//! lines and columns unchanged) before parsing:
//! - Clang/Abseil thread-safety annotations with their argument list (`void Lock() EXCLUSIVE_LOCK_FUNCTION() {`,
//!   `int n_ GUARDED_BY(mu_);`, `class LOCKABLE Mutex {`);
//! - an all-caps macro between `class`/`struct` and the class name (`class LEVELDB_EXPORT Slice {`), which
//!   tree-sitter-cpp reads as the class name.
//! Preprocessor lines, comments and literals are left as they are.

/// Clang thread-safety analysis attributes (also with the `ABSL_` prefix of Abseil).
const THREAD_SAFETY: &[&str] = &[
    "GUARDED_BY", "PT_GUARDED_BY", "GUARDED_VAR", "PT_GUARDED_VAR", "ACQUIRED_AFTER", "ACQUIRED_BEFORE",
    "EXCLUSIVE_LOCKS_REQUIRED", "SHARED_LOCKS_REQUIRED", "LOCKS_EXCLUDED", "LOCK_RETURNED", "LOCKABLE",
    "SCOPED_LOCKABLE", "EXCLUSIVE_LOCK_FUNCTION", "SHARED_LOCK_FUNCTION", "EXCLUSIVE_TRYLOCK_FUNCTION",
    "SHARED_TRYLOCK_FUNCTION", "UNLOCK_FUNCTION", "NO_THREAD_SAFETY_ANALYSIS", "ASSERT_EXCLUSIVE_LOCK",
    "ASSERT_SHARED_LOCK", "CAPABILITY", "SCOPED_CAPABILITY", "REQUIRES", "REQUIRES_SHARED", "ACQUIRE",
    "ACQUIRE_SHARED", "RELEASE", "RELEASE_SHARED", "TRY_ACQUIRE", "TRY_ACQUIRE_SHARED", "EXCLUDES",
    "ASSERT_CAPABILITY", "ASSERT_SHARED_CAPABILITY", "RETURN_CAPABILITY", "EXCLUSIVE_LOCKS_REQUIRED",
];

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn annotation(word: &str) -> bool {
    let word = word.strip_prefix("ABSL_").unwrap_or(word);
    THREAD_SAFETY.contains(&word)
}

fn all_caps(word: &str) -> bool {
    word.len() >= 2 && word.bytes().any(|b| b.is_ascii_uppercase()) && word.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Identifier tokens outside comments, literals and preprocessor lines: (start, end).
fn identifiers(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut line_start = true;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if b == b' ' || b == b'\t' || b == b'\r' {
            i += 1;
            continue;
        }
        if line_start && b == b'#' {
            // a directive with its continuation lines
            while i < bytes.len() {
                if bytes[i] == b'\n' && (i == 0 || bytes[i - 1] != b'\\') {
                    break;
                }
                i += 1;
            }
            continue;
        }
        line_start = false;
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if b == b'"' || b == b'\'' {
            // raw strings are rare in annotated code; a plain scan to the closing quote
            let quote = b;
            i += 1;
            while i < bytes.len() && bytes[i] != quote && bytes[i] != b'\n' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        if is_ident_start(b) && (i == 0 || !is_ident(bytes[i - 1])) {
            let start = i;
            while i < bytes.len() && is_ident(bytes[i]) {
                i += 1;
            }
            out.push((start, i));
            continue;
        }
        i += 1;
    }
    out
}

fn skip_space(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// The end of a balanced `( … )` starting at `i`, if one does.
fn group_end(bytes: &[u8], i: usize) -> Option<usize> {
    if bytes.get(i) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    for (k, b) in bytes.iter().enumerate().skip(i) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(k + 1);
                }
            }
            b'\n' if depth > 4 => return None,
            _ => {}
        }
    }
    None
}

/// the grammar reads an upper-case name with an underscore as a macro; before `::` it is a class or a
/// namespace. The offsets of those names, and the text to parse with their first letter in lower case (same offsets): the names
/// are read from the text as written ([`as_written`]).
pub fn upper_case_scopes(source: &str) -> (Vec<usize>, Option<String>) {
    let bytes = source.as_bytes();
    let found: Vec<usize> = identifiers(bytes).into_iter().filter(|&(start, end)| {
        let word = &source[start..end];
        all_caps(word) && word.contains('_') && bytes[start].is_ascii_uppercase() && (bytes[end..].starts_with(b"::") || declared_name(source, start, end))
    }).map(|(start, _)| start).collect();
    if found.is_empty() {
        return (found, None);
    }
    let mut out = bytes.to_vec();
    for at in &found {
        out[*at] = out[*at].to_ascii_lowercase();
    }
    let text = String::from_utf8(out).ok();
    (found, text)
}

/// `const int MAX_LENGTH = 15;`, `const char HASH_PREFIX[] = "4";`: a name after a type, not a macro. Never on a
/// line of the preprocessor, nor after a word that is no type or is itself written as a macro.
fn declared_name(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();
    let after = skip_space(bytes, end);
    let declares = match bytes.get(after) {
        Some(b'=') => bytes.get(after + 1) != Some(&b'='),
        Some(b'[' | b';') => true,
        _ => false,
    };
    let line = source[..start].rfind('\n').map_or(0, |i| i + 1);
    let before = source[line..start].trim_end();
    if !declares || before.is_empty() || before.trim_start().starts_with('#') || before.ends_with('\\') || before.len() == start - line && !before.ends_with(['*', '&']) {
        return false;
    }
    if before.ends_with(['*', '&', '>']) {
        return true;
    }
    let word = &before[before.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(0, |i| i + 1)..];
    word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && !all_caps(word)
        && !matches!(word, "return" | "goto" | "case" | "else" | "new" | "delete" | "throw" | "co_return" | "co_yield" | "using" | "namespace" | "typename" | "class" | "struct" | "enum" | "union"
            | "operator" | "not" | "and" | "or" | "do" | "const" | "constexpr" | "static" | "inline" | "extern" | "define")
}

/// The text with the names of [`upper_case_scopes`] as written; the ones blanked since stay blank.
pub fn as_written(source: &str, scopes: &[usize]) -> String {
    let mut out = source.as_bytes().to_vec();
    for at in scopes {
        out[*at] = out[*at].to_ascii_uppercase();
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_owned())
}

/// The source with annotation macros blanked, or `None` when there is none.
pub fn blank_annotations(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let tokens = identifiers(bytes);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (k, &(start, end)) in tokens.iter().enumerate() {
        let word = &source[start..end];
        if annotation(word) {
            let after = skip_space(bytes, end);
            let stop = group_end(bytes, after).unwrap_or(end);
            ranges.push((start, stop));
            continue;
        }
        // `class EXPORT Name {` / `struct EXPORT Name : Base {` / `class EXPORT Name final {`
        if all_caps(word) && k > 0 && matches!(&source[tokens[k - 1].0..tokens[k - 1].1], "class" | "struct") {
            let between = &source[tokens[k - 1].1..start];
            let Some(&(nstart, nend)) = tokens.get(k + 1) else { continue };
            if !between.trim().is_empty() || !source[end..nstart].trim().is_empty() {
                continue;
            }
            let rest = &source[nend..];
            let rest = rest.trim_start();
            let rest = rest.strip_prefix("final").map(str::trim_start).unwrap_or(rest);
            if rest.starts_with('{') || rest.starts_with(':') && !rest.starts_with("::") {
                ranges.push((start, end));
            }
        }
    }
    if ranges.is_empty() {
        return None;
    }
    let mut out = bytes.to_vec();
    for (start, stop) in ranges {
        for b in &mut out[start..stop] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    String::from_utf8(out).ok()
}

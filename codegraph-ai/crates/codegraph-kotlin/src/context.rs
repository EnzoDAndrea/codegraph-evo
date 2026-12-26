// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! context parameters and receivers
//! (`context(holder: Holder)`, `context(_: Holder)`, the older `context(Holder)`) before a declaration or a function type. The
//! grammar does not read them: a declaration that follows one lost its place in its class. Their bytes become spaces, so offsets,
//! lines and columns stay those of the file, and what they declare is kept beside the text.
//! the guard of a `when` branch (`is T if x.ready() ->`, `else if ready() ->`) is read as one more condition of
//! the branch: `if` becomes a comma, `else if` spaces.
use std::borrow::Cow;

/// One entry of a clause: the name it declares (`None` for a receiver, `_` for a parameter without a name) and its type as written.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextItem {
    pub name: Option<String>,
    pub ty: String,
}

/// The clauses written before the declaration that starts at `declaration`.
#[derive(Debug, Clone, PartialEq)]
pub struct Context {
    pub declaration: usize,
    pub items: Vec<ContextItem>,
}

/// A source as the grammar reads it.
#[derive(Debug)]
pub struct Prepared<'s> {
    pub text: Cow<'s, str>,
    pub contexts: Vec<Context>,
    /// Where the condition of each guard starts.
    pub guards: Vec<usize>,
}

/// Words after which `if` starts an expression.
const BEFORE_IF: &[&str] = &["return", "throw", "in", "is", "as", "do", "else", "try", "finally", "and", "or", "to", "by", "when", "if", "while", "for"];

/// The condition of the guard whose `if` ends at `end`: a `->` follows on the same line, or on lines the condition goes on over.
fn guard(src: &[u8], end: usize) -> Option<usize> {
    let start = next_token(src, end);
    let mut last = b' ';
    let mut k = start;
    while k < src.len() {
        if let Some(next) = skip(src, k) {
            if !src[k..].starts_with(b"/") {
                last = b'"';
            }
            k = next.max(k + 1);
            continue;
        }
        match src[k] {
            b'(' | b'[' => {
                k = braces(src, k);
                last = b')';
                continue;
            }
            // a lambda; a block or the next statement ends the search
            b'{' if last != b')' => {
                k = braces(src, k);
                last = b'}';
                continue;
            }
            b'-' if src.get(k + 1) == Some(&b'>') => return (k > start).then_some(start),
            b'{' | b'}' | b';' | b',' | b')' | b']' => return None,
            b'\n' => {
                let next = &src[next_token(src, k)..];
                if !matches!(last, b'&' | b'|' | b'(' | b'.' | b'=') && !next.starts_with(b"&&") && !next.starts_with(b"||") {
                    return None;
                }
            }
            b if !b.is_ascii_whitespace() => last = b,
            _ => {}
        }
        k += 1;
    }
    None
}

/// The words a Kotlin declaration may start with (annotations apart).
const DECLARATION: &[&str] = &[
    "fun", "val", "var", "class", "interface", "object", "typealias", "enum", "annotation", "data", "sealed", "value", "inner", "companion", "public", "private", "internal", "protected",
    "open", "abstract", "final", "override", "lateinit", "const", "inline", "noinline", "crossinline", "infix", "operator", "tailrec", "suspend", "external", "expect", "actual",
];

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// The first byte after a comment, a string or a character literal that starts at `i`; `None` when none starts there.
fn skip(src: &[u8], i: usize) -> Option<usize> {
    let rest = &src[i..];
    if rest.starts_with(b"//") {
        return Some(rest.iter().position(|b| *b == b'\n').map_or(src.len(), |n| i + n));
    }
    if rest.starts_with(b"/*") {
        // comments nest
        let (mut depth, mut k) = (0usize, i);
        while k < src.len() {
            if src[k..].starts_with(b"/*") {
                depth += 1;
                k += 2;
            } else if src[k..].starts_with(b"*/") {
                depth -= 1;
                k += 2;
                if depth == 0 {
                    return Some(k);
                }
            } else {
                k += 1;
            }
        }
        return Some(src.len());
    }
    let raw = rest.starts_with(b"\"\"\"");
    if raw || rest.first() == Some(&b'"') {
        let mut k = i + if raw { 3 } else { 1 };
        while k < src.len() {
            if src[k..].starts_with(b"${") {
                k = braces(src, k + 1);
            } else if raw && src[k..].starts_with(b"\"\"\"") {
                k += 3;
                // `""""` ends with a quote of the text
                while src.get(k) == Some(&b'"') {
                    k += 1;
                }
                return Some(k);
            } else if !raw && src[k] == b'\\' {
                k += 2;
            } else if !raw && matches!(src[k], b'"' | b'\n') {
                return Some(k + 1);
            } else {
                k += 1;
            }
        }
        return Some(src.len());
    }
    if rest.first() == Some(&b'\'') {
        let mut k = i + 1;
        while k < src.len() && src[k] != b'\n' {
            match src[k] {
                b'\\' => k += 2,
                b'\'' => return Some(k + 1),
                _ => k += 1,
            }
        }
        return Some(k.min(src.len()));
    }
    if rest.first() == Some(&b'`') {
        return rest[1..].iter().position(|b| matches!(b, b'`' | b'\n')).map(|n| i + n + 2);
    }
    None
}

/// The byte after the bracket that closes the one at `i`.
fn braces(src: &[u8], i: usize) -> usize {
    let mut depth = 0usize;
    let mut k = i;
    while k < src.len() {
        if let Some(next) = skip(src, k) {
            k = next.max(k + 1);
            continue;
        }
        match src[k] {
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return k + 1;
                }
            }
            _ => {}
        }
        k += 1;
    }
    src.len()
}

/// The next byte that is neither a space nor in a comment.
fn next_token(src: &[u8], mut i: usize) -> usize {
    while i < src.len() {
        if src[i].is_ascii_whitespace() {
            i += 1;
        } else if src[i..].starts_with(b"//") || src[i..].starts_with(b"/*") {
            i = skip(src, i).unwrap_or(src.len());
        } else {
            break;
        }
    }
    i
}

/// The entries of a clause, its parentheses left out; `None` when it is not one.
fn items(src: &str) -> Option<Vec<ContextItem>> {
    // the comments blanked
    let mut text = src.as_bytes().to_vec();
    let mut i = 0;
    while i < text.len() {
        match skip(&text, i) {
            Some(end) if text[i..].starts_with(b"/") => {
                text[i..end].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
                i = end;
            }
            // no string in a type
            Some(end) if text[i] != b'`' => return if end > i { None } else { Some(Vec::new()) },
            Some(end) => i = end,
            None => i += 1,
        }
    }
    let text = String::from_utf8(text).ok()?;
    let mut parts = Vec::new();
    let (mut depth, mut from) = (0i32, 0usize);
    let bytes = text.as_bytes();
    for (k, b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'<' | b'[' => depth += 1,
            b'>' if k > 0 && bytes[k - 1] == b'-' => {}
            b')' | b'>' | b']' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&text[from..k]);
                from = k + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[from..]);
    if parts.last().is_some_and(|p| p.trim().is_empty()) {
        parts.pop();
    }
    let mut out = Vec::new();
    for part in parts {
        let part = part.trim();
        let name = part.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '`' | '$'))).next().unwrap_or("");
        let rest = part[name.len()..].trim_start();
        let (name, ty) = match rest.strip_prefix(':').filter(|r| !name.is_empty() && !r.starts_with(':')) {
            Some(ty) => (Some(name.trim_matches('`').to_owned()), ty.trim()),
            None => (None, part),
        };
        // a type: `A.B<C>`, `(A) -> B`, `A?`
        let shaped = ty.chars().all(|c| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '_' | '.' | '<' | '>' | ',' | '?' | '*' | '(' | ')' | '-' | '&' | '`' | ':' | '@'));
        let named = ty.starts_with('(') || ty.split(['<', '?']).next().unwrap_or("").rsplit('.').next().is_some_and(|l| l.trim().chars().next().is_some_and(char::is_uppercase));
        if ty.is_empty() || !shaped || name.is_none() && !named {
            return None;
        }
        out.push(ContextItem { name, ty: ty.to_owned() });
    }
    (!out.is_empty()).then_some(out)
}

/// The source with its context clauses blanked and its guards made conditions, and what they say.
pub fn prepare(source: &str) -> Prepared<'_> {
    let whole = || Prepared { text: Cow::Borrowed(source), contexts: Vec::new(), guards: Vec::new() };
    if !source.contains("context") && !source.contains("when") {
        return whole();
    }
    let src = source.as_bytes();
    let mut blank: Vec<(usize, usize)> = Vec::new();
    let mut found: Vec<Context> = Vec::new();
    // clauses that follow each other belong to one declaration
    let mut waiting: Vec<ContextItem> = Vec::new();
    // the `if` of each guard, and the `else` before it
    let mut commas: Vec<usize> = Vec::new();
    let mut guards: Vec<usize> = Vec::new();
    // the last word, when nothing but spaces of the same line stands after it
    let mut word_before: Option<(usize, usize)> = None;
    let mut i = 0;
    let mut previous = b'\n';
    while i < src.len() {
        if let Some(end) = skip(src, i) {
            if !src[i..].starts_with(b"/") {
                previous = b'"';
                word_before = None;
            }
            i = end.max(i + 1);
            continue;
        }
        if !word_byte(src[i]) {
            if !src[i].is_ascii_whitespace() {
                previous = src[i];
                word_before = None;
            } else if src[i] == b'\n' {
                previous = b'\n';
                word_before = None;
            }
            i += 1;
            continue;
        }
        let end = i + src[i..].iter().take_while(|b| word_byte(**b)).count();
        let open = next_token(src, end);
        if &src[i..end] == b"context" && src.get(open) == Some(&b'(') && previous != b'.' {
            let close = braces(src, open);
            let after = next_token(src, close);
            let word_end = after + src[after..].iter().take_while(|b| word_byte(**b)).count();
            let word = &source[after..word_end];
            // `val f: context(A) () -> B`
            let in_type = previous == b':' && src.get(after) == Some(&b'(');
            let declares = src.get(after) == Some(&b'@') || DECLARATION.contains(&word) || word == "context" && src.get(next_token(src, word_end)) == Some(&b'(');
            if close <= src.len() && src[close - 1] == b')' && (in_type || declares) {
                if let Some(list) = items(&source[open + 1..close - 1]) {
                    blank.push((i, close));
                    if declares {
                        waiting.extend(list);
                        if word != "context" {
                            found.push(Context { declaration: after, items: std::mem::take(&mut waiting) });
                        }
                    }
                    previous = b'\n';
                    i = close;
                    continue;
                }
            }
        }
        if &src[i..end] == b"if" {
            let before = word_before.map(|(a, b)| &source[a..b]);
            // the end of a condition: a name, a literal, a call, a type
            let ended = match before {
                Some(word) => !BEFORE_IF.contains(&word),
                None => matches!(previous, b')' | b']' | b'>' | b'?' | b'"' | b'}'),
            };
            if let (true, Some(start)) = (ended || before == Some("else"), guard(src, end)) {
                match word_before.filter(|_| before == Some("else")) {
                    Some((from, _)) => blank.push((from, end)),
                    None => commas.push(i),
                }
                guards.push(start);
            }
        }
        previous = b'a';
        word_before = Some((i, end));
        i = end;
    }
    if blank.is_empty() && commas.is_empty() {
        return whole();
    }
    let mut out = src.to_vec();
    for (from, to) in blank {
        out[from..to].iter_mut().filter(|b| !matches!(b, b'\n' | b'\r')).for_each(|b| *b = b' ');
    }
    for at in commas {
        out[at..at + 2].copy_from_slice(b", ");
    }
    // whole tokens were overwritten with ASCII bytes: the text stays UTF-8
    Prepared { text: Cow::Owned(String::from_utf8(out).unwrap_or_else(|_| source.to_owned())), contexts: found, guards }
}

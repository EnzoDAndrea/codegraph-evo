// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! an invocation of a
//! function-like macro `#define`d in the same file, written at file or namespace scope as a statement of its own
//! (`GMOCK_DEFINE_DEFAULT_ACTION_FOR_RETURN_TYPE_(signed long, 0L);`), is not C++ syntax the parser can read: it
//! swallows or requalifies the declarations after it. Such invocations are blanked before parsing (every byte but
//! line breaks becomes a space), so offsets, lines and columns of the rest of the file are unchanged. Nothing else is
//! blanked: invocations inside classes, functions or initializers, invocations that are part of a declaration
//! (`MACRO(x) int f();`, also on the line before it, or preceded by other tokens) and invocations followed by a body
//! (`{`). It extends to macros the file does not
//! define when no declaration can continue the invocation (no `;`, then a directive, `}`, `namespace` or the end of
//! the file), to `namespace` after an invocation of a macro of the file, and to the macros of the file that expand
//! only to pragmas (whatever follows).
use std::borrow::Cow;
#[path = "macro_expansion.rs"]
pub mod expansion;
use std::collections::HashSet;

/// The names of the function-like macros the file defines (`#define NAME(`, no space before the parenthesis).
fn defined_function_macros(source: &[u8]) -> HashSet<&[u8]> {
    let mut names = HashSet::new();
    for line in source.split(|b| *b == b'\n') {
        let line = trim_start(line);
        let Some(rest) = line.strip_prefix(b"#") else { continue };
        let rest = trim_start(rest);
        let Some(rest) = rest.strip_prefix(b"define") else { continue };
        if !rest.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            continue;
        }
        let rest = trim_start(rest);
        let end = rest.iter().position(|b| !is_ident(*b)).unwrap_or(rest.len());
        if end > 0 && rest.get(end) == Some(&b'(') {
            names.insert(&rest[..end]);
        }
    }
    names
}

fn trim_start(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|b| *b != b' ' && *b != b'\t').unwrap_or(s.len());
    &s[start..]
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Lexical scanner over the source: skips comments, literals and preprocessor lines.
struct Scanner<'a> {
    s: &'a [u8],
    i: usize,
}

#[derive(Debug, Clone, PartialEq)]
enum Token<'a> {
    Ident(&'a [u8]),
    Punct(u8),
    /// a string, character or number literal
    Literal,
    /// a preprocessor directive line (with its continuations)
    Directive,
}

impl<'a> Scanner<'a> {
    /// The next token and its start, or None at the end.
    fn next(&mut self) -> Option<(usize, Token<'a>)> {
        let s = self.s;
        loop {
            while self.i < s.len() && s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.i >= s.len() {
                return None;
            }
            if s[self.i..].starts_with(b"//") {
                while self.i < s.len() && s[self.i] != b'\n' {
                    // a line comment continues after a backslash-newline
                    if s[self.i] == b'\\' && s.get(self.i + 1) == Some(&b'\n') {
                        self.i += 1;
                    }
                    self.i += 1;
                }
                continue;
            }
            if s[self.i..].starts_with(b"/*") {
                self.i = s[self.i + 2..].windows(2).position(|w| w == b"*/").map(|p| self.i + 2 + p + 2).unwrap_or(s.len());
                continue;
            }
            break;
        }
        let start = self.i;
        let b = s[start];
        if b == b'#' && self.at_line_start(start) {
            while self.i < s.len() && s[self.i] != b'\n' {
                if s[self.i] == b'\\' && s.get(self.i + 1) == Some(&b'\n') {
                    self.i += 1;
                } else if s[self.i..].starts_with(b"/*") {
                    // a block comment may span lines inside a directive
                    self.i = s[self.i + 2..].windows(2).position(|w| w == b"*/").map(|p| self.i + 2 + p + 1).unwrap_or(s.len());
                }
                self.i += 1;
            }
            return Some((start, Token::Directive));
        }
        if b.is_ascii_digit() || (b == b'.' && s.get(start + 1).is_some_and(u8::is_ascii_digit)) {
            // numbers with digit separators (`1'000`) and exponents
            self.i += 1;
            while self.i < s.len() {
                let c = s[self.i];
                if is_ident(c) || c == b'.' || (c == b'\'' && s.get(self.i + 1).is_some_and(|n| is_ident(*n))) {
                    self.i += 1;
                } else if (c == b'+' || c == b'-') && matches!(s[self.i - 1], b'e' | b'E' | b'p' | b'P') {
                    self.i += 1;
                } else {
                    break;
                }
            }
            return Some((start, Token::Literal));
        }
        if is_ident(b) {
            while self.i < s.len() && is_ident(s[self.i]) {
                self.i += 1;
            }
            let word = &s[start..self.i];
            // raw strings: R"delim( … )delim" with an optional encoding prefix
            if s.get(self.i) == Some(&b'"') && word.ends_with(b"R") && matches!(word, b"R" | b"LR" | b"uR" | b"UR" | b"u8R") {
                let open = self.i + 1;
                let Some(paren) = s[open..].iter().position(|c| *c == b'(').map(|p| open + p) else {
                    self.i = s.len();
                    return Some((start, Token::Literal));
                };
                let mut close = Vec::with_capacity(paren - open + 2);
                close.push(b')');
                close.extend_from_slice(&s[open..paren]);
                close.push(b'"');
                self.i = s[paren..].windows(close.len()).position(|w| w == close.as_slice()).map(|p| paren + p + close.len()).unwrap_or(s.len());
                return Some((start, Token::Literal));
            }
            if s.get(self.i).is_some_and(|c| *c == b'"' || *c == b'\'') && matches!(word, b"L" | b"u" | b"U" | b"u8") {
                return self.quoted(start);
            }
            return Some((start, Token::Ident(word)));
        }
        if b == b'"' || b == b'\'' {
            return self.quoted(start);
        }
        self.i += 1;
        Some((start, Token::Punct(b)))
    }

    fn quoted(&mut self, start: usize) -> Option<(usize, Token<'a>)> {
        let s = self.s;
        let quote = s[self.i];
        self.i += 1;
        while self.i < s.len() && s[self.i] != quote && s[self.i] != b'\n' {
            if s[self.i] == b'\\' {
                self.i += 1;
            }
            self.i += 1;
        }
        self.i = (self.i + 1).min(s.len());
        Some((start, Token::Literal))
    }

    fn at_line_start(&self, at: usize) -> bool {
        self.s[..at].iter().rev().take_while(|b| **b != b'\n').all(|b| *b == b' ' || *b == b'\t')
    }
}

/// The source with the file/namespace-scope invocations of the file's function-like macros blanked, except the
/// ranges `keep(start, end)` accepts (invocations the parser already reads as a whole); borrowed when there is none.
pub(crate) fn blank_scope_macro_invocations(source: &str, keep: impl Fn(usize, usize) -> bool) -> Cow<'_, str> {
    let bytes = source.as_bytes();
    let mut ranges = scope_macro_invocations(source);
    ranges.retain(|&(start, end)| !keep(start, end));
    if ranges.is_empty() {
        return Cow::Borrowed(source);
    }
    let mut out = bytes.to_vec();
    for (start, end) in ranges {
        for b in &mut out[start..end] {
            if *b != b'\n' && *b != b'\r' {
                *b = b' ';
            }
        }
    }
    // only ASCII bytes were replaced by spaces, outside multi-byte sequences (token boundaries)
    Cow::Owned(String::from_utf8(out).unwrap_or_else(|_| source.to_owned()))
}

/// The byte ranges of the macro invocations at namespace scope that are no declaration of their own.
pub(crate) fn scope_macro_invocations(source: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let macros = defined_function_macros(bytes);
    let pragmas = pragma_function_macros(bytes);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut scanner = Scanner { s: bytes, i: 0 };
    // one entry per open brace: true for a namespace or `extern "C"` body (namespace scope continues inside)
    let mut braces: Vec<bool> = Vec::new();
    // the tokens of the current statement at namespace scope
    let mut statement: Vec<Token> = Vec::new();
    while let Some((start, token)) = scanner.next() {
        let at_scope = braces.iter().all(|namespace| *namespace);
        match token {
            Token::Directive => {
                // a directive ends nothing but never starts a statement either
                continue;
            }
            Token::Punct(b'{') => {
                let namespace = at_scope && opens_namespace(&statement);
                braces.push(namespace);
                statement.clear();
            }
            Token::Punct(b'}') => {
                braces.pop();
                statement.clear();
            }
            Token::Punct(b';') => statement.clear(),
            // a macro of the file that expands only to pragmas is never part of the
            // declaration after it
            Token::Ident(name) if at_scope && statement.is_empty() && pragmas.contains(name) => {
                let save = scanner.i;
                if let Some(end) = pragma_invocation_end(&mut scanner) {
                    ranges.push((start, end));
                    continue;
                }
                scanner.i = save;
                statement.push(Token::Ident(name));
            }
            Token::Ident(name) if at_scope && statement.is_empty() && macros.contains(name) => {
                let save = scanner.i;
                if let Some(end) = invocation_end(&mut scanner, &macros) {
                    ranges.push((start, end));
                    continue;
                }
                scanner.i = save;
                statement.push(Token::Ident(name));
            }
            // an invocation of a function-like macro the file does not define (an included
            // header's, `GTEST_DISABLE_MSC_WARNINGS_PUSH_(4251)`), alone at namespace scope with no `;`, before a
            // directive, a `}`, a `namespace` or the end of the file: no declaration can end that way
            Token::Ident(name) if at_scope && statement.is_empty() && !is_keyword(name) => {
                let save = scanner.i;
                if let Some(end) = foreign_invocation_end(&mut scanner) {
                    ranges.push((start, end));
                    continue;
                }
                scanner.i = save;
                // (A4) an identifier before a namespace definition (`FMT_BEGIN_NAMESPACE`), on the lines before it or
                // on the same line: no C++ form puts an identifier before `namespace`
                let mut look = Scanner { s: scanner.s, i: save };
                let alone = match look.next() {
                    Some((_, Token::Ident(b"namespace"))) => true,
                    Some((_, Token::Ident(b"inline"))) => next_is_namespace(&look),
                    _ => false,
                };
                if alone {
                    ranges.push((start, save));
                    continue;
                }
                statement.push(Token::Ident(name));
            }
            other => {
                if at_scope {
                    statement.push(other);
                }
            }
        }
    }
    ranges
}

/// the function-like macros written in one branch of a `#if` group whose other branches declare a function of
/// that name (`#if A void debug(const String&); #else #define debug(x) #endif`): in the build that has it, the function is called.
pub(crate) fn macros_beside_functions(source: &str) -> HashSet<String> {
    #[derive(Default)]
    struct Branch<'a> {
        lines: Vec<&'a str>,
        macros: Vec<String>,
    }
    let mut out = HashSet::new();
    let mut open: Vec<Vec<Branch>> = Vec::new();
    let mut comment = false;
    let mut continued = false;
    for line in source.lines() {
        let trimmed = line.trim();
        let in_comment = comment;
        if comment {
            comment = !trimmed.contains("*/");
        } else if trimmed.starts_with("/*") {
            comment = !trimmed.contains("*/");
        }
        let rest = continued;
        continued = line.ends_with('\\') && (rest || trimmed.starts_with('#'));
        if in_comment || rest || trimmed.starts_with("/*") || trimmed.starts_with("//") {
            continue;
        }
        let Some(directive) = trimmed.strip_prefix('#').map(str::trim_start) else {
            if let Some(branch) = open.last_mut().and_then(|g| g.last_mut()) {
                branch.lines.push(line);
            }
            continue;
        };
        if directive.starts_with("if") {
            open.push(vec![Branch::default()]);
        } else if directive.starts_with("el") {
            if let Some(group) = open.last_mut() {
                group.push(Branch::default());
            }
        } else if directive.starts_with("endif") {
            let Some(group) = open.pop() else { continue };
            for (i, branch) in group.iter().enumerate() {
                for name in &branch.macros {
                    let declares = |line: &str| line.match_indices(name.as_str()).any(|(at, _)| {
                        let after = line[at + name.len()..].trim_start();
                        let before = line[..at].trim_end();
                        // (a type before it: a declaration, not a call)
                        after.starts_with('(') && !line[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                            && before.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '*' | '&' | '>')) && !before.ends_with("return")
                    });
                    if group.iter().enumerate().any(|(j, other)| i != j && other.lines.iter().any(|l| declares(l))) {
                        out.insert(name.clone());
                    }
                }
            }
            // (what a group holds is held by the branch around it)
            if let Some(around) = open.last_mut().and_then(|g| g.last_mut()) {
                for branch in group {
                    around.lines.extend(branch.lines);
                    around.macros.extend(branch.macros);
                }
            }
        } else if let Some(rest) = directive.strip_prefix("define") {
            let rest = rest.trim_start();
            let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if !name.is_empty() && rest[name.len()..].starts_with('(') {
                if let Some(branch) = open.last_mut().and_then(|g| g.last_mut()) {
                    branch.macros.push(name);
                }
            }
        }
    }
    out
}

fn all_capitals(w: &[u8]) -> bool {
    w[0].is_ascii_uppercase() && !w.iter().any(u8::is_ascii_lowercase)
        // (`PRIu64`, `SCNx32`)
        || w.starts_with(b"PRI") || w.starts_with(b"SCN")
}

/// the words before a declaration that only a macro can be (`force_inline Tile load(const int* p)`,
/// `my_export static int f();`), blanked, offsets unchanged. No C++ declaration has a name, then a type, then the name it declares: the
/// first is a macro whatever its definition, which is most often in another file. A name in capitals with a `_` (`LIB_INLINE void f()`)
/// alone on its line outside a class may be a macro that opens a namespace: it stays; a word before a class name, in an argument list or in an expression stays.
pub(crate) fn blank_leading_macros(source: &str) -> Option<String> {
    const TYPES: [&[u8]; 17] = [b"void", b"bool", b"char", b"short", b"int", b"long", b"float", b"double", b"signed", b"unsigned", b"auto", b"wchar_t", b"char8_t", b"char16_t",
        b"char32_t", b"typename", b"decltype"];
    const SPECIFIERS: [&[u8]; 12] = [b"static", b"inline", b"virtual", b"constexpr", b"consteval", b"constinit", b"explicit", b"friend", b"extern", b"const", b"volatile", b"thread_local"];
    const OTHERS: [&[u8]; 74] = [b"alignas", b"alignof", b"and", b"and_eq", b"asm", b"bitand", b"bitor", b"break", b"case", b"catch", b"class", b"compl", b"concept", b"const_cast", b"continue",
        b"co_await", b"co_return", b"co_yield", b"default", b"delete", b"do", b"dynamic_cast", b"else", b"enum", b"export", b"false", b"final", b"for", b"goto", b"if", b"import", b"module", b"mutable",
        b"namespace", b"new", b"noexcept", b"not", b"not_eq", b"nullptr", b"operator", b"or", b"or_eq", b"override", b"private", b"protected", b"public", b"register", b"reinterpret_cast",
        b"requires", b"return", b"signals", b"sizeof", b"slots", b"static_assert", b"static_cast", b"struct", b"switch", b"template", b"this", b"throw", b"true", b"try", b"typedef", b"typeid",
        b"union", b"using", b"while", b"xor", b"xor_eq", b"emit", b"__attribute__", b"__declspec", b"__extension__", b"__asm__"];
    let keyword = |w: &[u8]| TYPES.contains(&w) || SPECIFIERS.contains(&w) || OTHERS.contains(&w);
    let of_grammar = |w: &[u8]| w.contains(&b'_') && w[0].is_ascii_uppercase() && w.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
        || matches!(w, b"absl_nullable" | b"absl_nonnull" | b"absl_nullability_unknown" | b"__host__" | b"__device__" | b"__global__" | b"__forceinline__" | b"__noinline__");
    let mut scanner = Scanner { s: source.as_bytes(), i: 0 };
    let mut tokens: Vec<(usize, Token)> = Vec::new();
    while let Some(token) = scanner.next() {
        tokens.push(token);
    }
    let same_line = |i: usize| tokens.get(i + 1).is_some_and(|(next, _)| !source.as_bytes()[tokens[i].0..*next].contains(&b'\n'));
    let ident = |i: usize| match tokens.get(i) { Some((_, Token::Ident(w))) => Some(*w), _ => None };
    let punct = |i: usize, b: u8| matches!(tokens.get(i), Some((_, Token::Punct(p))) if *p == b);
    // `< … >` from `i`: the index after it
    let angles = |mut i: usize| -> Option<usize> {
        let mut depth = 0i32;
        let from = i;
        while i < tokens.len() && i < from + 200 {
            match &tokens[i].1 {
                Token::Punct(b'<') => depth += 1,
                Token::Punct(b'>') => depth -= 1,
                Token::Punct(b';' | b'{' | b'}') => return None,
                _ => {}
            }
            i += 1;
            if depth == 0 {
                return Some(i);
            }
        }
        None
    };
    // `a::b<c>::d` from `i`: the index after it
    let path = |mut i: usize| -> Option<usize> {
        if punct(i, b':') && punct(i + 1, b':') {
            i += 2;
        }
        loop {
            ident(i).filter(|w| !keyword(w))?;
            i += 1;
            if punct(i, b'<') {
                i = angles(i)?;
            }
            if !(punct(i, b':') && punct(i + 1, b':')) {
                return Some(i);
            }
            i += 2;
        }
    };
    // a type and the name it is given: `const std::vector<int>& name(`
    let declares = |mut i: usize| -> bool {
        while ident(i).is_some_and(|w| SPECIFIERS.contains(&w)) {
            i += 1;
        }
        let mut built_in = false;
        while ident(i).is_some_and(|w| TYPES.contains(&w)) {
            if matches!(ident(i), Some(b"typename" | b"decltype")) {
                return true;
            }
            built_in = true;
            i += 1;
        }
        if !built_in {
            match path(i) {
                Some(next) => i = next,
                None => return false,
            }
        }
        while ident(i) == Some(b"const") || punct(i, b'*') || punct(i, b'&') {
            i += 1;
        }
        if ident(i) == Some(b"operator") {
            return true;
        }
        // (`QML_ELEMENT Q_PROPERTY(…)`: two macros)
        if !built_in && i > 0 && ident(i - 1).is_some_and(of_grammar) && ident(i).is_some_and(of_grammar) {
            return false;
        }
        match path(i) {
            Some(end) => matches!(tokens.get(end), Some((_, Token::Punct(b'(' | b';' | b'=' | b'{' | b'[')))),
            None => false,
        }
    };
    // what stands for a parameter written by a macro: the server reads it as a condition it does not know
    const RESTRICTED: &[u8] = b"int enable_if";
    let mut restricted: Vec<(usize, usize)> = Vec::new();
    let mut blanked: Vec<(usize, usize)> = Vec::new();
    let (mut start, mut depth, mut i) = (true, 0i32, 0usize);
    // the open braces: whether each is the body of a class (`class C : public B {`)
    let (mut bodies, mut head): (Vec<bool>, bool) = (Vec::new(), false);
    while i < tokens.len() {
        match &tokens[i].1 {
            Token::Ident(b"class" | b"struct" | b"union") => head = true,
            Token::Ident(b"enum") | Token::Punct(b'(' | b')' | b'=' | b';') => head = false,
            Token::Punct(b'{') => { bodies.push(head); head = false; }
            Token::Punct(b'}') => { bodies.pop(); head = false; }
            _ => {}
        }
        match &tokens[i].1 {
            Token::Punct(b'(' | b'[') => { depth += 1; start = false; }
            Token::Punct(b')' | b']') => { depth -= 1; start = false; }
            Token::Punct(b';' | b'{' | b'}') => { depth = 0; start = true; }
            Token::Punct(b':') => start = i > 0 && matches!(ident(i - 1), Some(b"public" | b"private" | b"protected" | b"slots" | b"signals")),
            Token::Directive => {}
            // `extern "C"`
            Token::Literal => start = i > 0 && ident(i - 1) == Some(b"extern"),
            Token::Punct(_) => start = false,
            Token::Ident(b"template") if punct(i + 1, b'<') => {
                if let Some(end) = angles(i + 1) {
                    // `template <class T, LIB_ENABLE_IF(is_text<T>::value)>`: a parameter that only restricts the others (those of members are
                    // read with their class)
                    let (mut nested, mut j) = (0i32, i + 2);
                    while j < end && bodies.last() != Some(&true) {
                        let first = nested == 0 && (punct(j - 1, b',') || punct(j - 1, b'<') && j == i + 2);
                        if let (true, Some(w), Some(close)) = (first, ident(j), parameter_macro(&tokens, j)) {
                            let (from, to) = (tokens[j].0, tokens[close].0 + 1);
                            if all_capitals(w) && to - from >= RESTRICTED.len() {
                                restricted.push((from, to));
                            }
                            j = close + 1;
                            continue;
                        }
                        match tokens[j].1 {
                            Token::Punct(b'<' | b'(' | b'[') => nested += 1,
                            Token::Punct(b'>' | b')' | b']') => nested -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                    i = end;
                    start = true;
                    continue;
                }
                start = false;
            }
            Token::Ident(w) if start && depth == 0 && SPECIFIERS.contains(w) => {}
            // `LIB_BEGIN_EXPORT template <class T> class C {`: a macro alone before a declaration
            Token::Ident(w) if start && depth == 0 && w.contains(&b'_') && all_capitals(w) && matches!(ident((i + 1..).find(|k| !ident(*k).is_some_and(of_grammar)).unwrap_or(i)), Some(b"template" | b"class" | b"struct" | b"union" | b"enum" | b"using" | b"typedef")) => {
                blanked.push((tokens[i].0, tokens[i].0 + w.len()));
            }
            Token::Ident(w) if start && depth == 0 && !keyword(w) && !(of_grammar(w) && !same_line(i) && bodies.last() != Some(&true)) && ident(i + 1).is_some_and(|n| !OTHERS.contains(&n)) => {
                // (`Foo const& f();`: the type written first; `my_export my_inline T f();`: several)
                let mut last = i;
                while last < i + 3 && !matches!(ident(last + 1), Some(b"const" | b"volatile")) && !declares(last + 1) && ident(last + 1).is_some_and(|n| !keyword(n)) {
                    last += 1;
                }
                if !matches!(ident(last + 1), Some(b"const" | b"volatile")) && declares(last + 1) {
                    for k in i..=last {
                        blanked.push((tokens[k].0, tokens[k].0 + ident(k).map_or(0, <[u8]>::len)));
                    }
                    i = last;
                } else {
                    start = false;
                }
            }
            // `PUBLIC(Status) check(int x)`: a macro around the type
            Token::Ident(w) if start && depth == 0 && all_capitals(w) && punct(i + 1, b'(') => {
                let mut end = i + 2;
                while ident(end).is_some() || punct(end, b':') || punct(end, b'*') || punct(end, b'&') {
                    end += 1;
                }
                if end > i + 2 && punct(end, b')') && ident(end + 1).is_some_and(|n| !keyword(n) && !all_capitals(n)) && punct(end + 2, b'(') && ident(end - 1).is_none_or(|n| !SPECIFIERS.contains(&n)) {
                    blanked.push((tokens[i].0, tokens[i + 1].0 + 1));
                    blanked.push((tokens[end].0, tokens[end].0 + 1));
                    i = end;
                }
                start = false;
            }
            // (a macro alone on its line ends there)
            Token::Ident(w) if start && depth == 0 && of_grammar(w) && !same_line(i) => {}
            Token::Ident(_) => start = false,
        }
        i += 1;
    }
    // `value(char x LIB_BUILTIN)`: a name after the name of a parameter
    for i in 3..tokens.len() {
        let (Some(w), Some(name)) = (ident(i), ident(i - 1)) else { continue };
        let typed = ident(i - 2).is_some_and(|t| !SPECIFIERS.contains(&t) && !OTHERS.contains(&t)) || punct(i - 2, b'*') || punct(i - 2, b'&');
        if typed && w.contains(&b'_') && all_capitals(w) && !keyword(name) && !all_capitals(name) && (punct(i + 1, b')') || punct(i + 1, b',')) {
            blanked.push((tokens[i].0, tokens[i].0 + w.len()));
        }
    }
    // `bool empty() const LIB_NOEXCEPT {`: a name after the parameters of a function
    for i in 2..tokens.len() {
        let Some(w) = ident(i) else { continue };
        let after = ident(i - 1) == Some(b"const") && punct(i - 2, b')') && (punct(i + 1, b'{') || punct(i + 1, b';') || punct(i + 1, b'=') || matches!(ident(i + 1), Some(b"override" | b"final" | b"noexcept")))
            || punct(i - 1, b')') && punct(i + 1, b'{');
        if after && w.contains(&b'_') && all_capitals(w) {
            blanked.push((tokens[i].0, tokens[i].0 + w.len()));
        }
    }
    // `"0" RED "12" RESET, f(x)`: a name beside a text is a macro that holds a text
    let text = |i: usize| matches!(tokens.get(i), Some((at, Token::Literal)) if source.as_bytes()[*at] == b'"');
    let mut chain = usize::MAX;
    for i in 1..tokens.len() {
        let Token::Ident(w) = &tokens[i].1 else { continue };
        let after = chain == i - 1 || text(i - 1) && source.as_bytes()[tokens[i].0 - 1].is_ascii_whitespace();
        if after && !keyword(w) && matches!(tokens.get(i + 1), Some((_, Token::Ident(_) | Token::Literal | Token::Punct(b',' | b')' | b';')))) && all_capitals(w) {
            blanked.push((tokens[i].0, tokens[i].0 + w.len()));
            chain = i;
        }
    }
    if blanked.is_empty() && restricted.is_empty() {
        return None;
    }
    let mut out = source.as_bytes().to_vec();
    for (from, to) in blanked {
        out[from..to].fill(b' ');
    }
    for (from, to) in restricted {
        out[from..to].iter_mut().filter(|c| !matches!(**c, b'\n' | b'\r')).for_each(|c| *c = b' ');
        out[from..from + RESTRICTED.len()].copy_from_slice(RESTRICTED);
    }
    String::from_utf8(out).ok()
}

/// a C++ keyword or a compiler keyword written like a call (`decltype(x)`,
/// `__attribute__((x))`): never a macro the file could not define.
fn is_keyword(name: &[u8]) -> bool {
    KEYWORDS.contains(&name)
        || TYPE_KEYWORDS.contains(&name)
        || NON_TYPE_SPECIFIERS.contains(&name)
        || matches!(
            name,
            b"__attribute__" | b"__declspec" | b"__asm__" | b"__asm" | b"typeof" | b"__typeof__" | b"__extension__"
                | b"noexcept" | b"volatile" | b"extern" | b"thread_local" | b"char"
        )
}

/// after an identifier the file does not define as a macro, `( … )` balanced with no `;`,
/// `{`, `}` or directive inside, and then, on a later line, a directive, a `}`, a `namespace` (`inline namespace`)
/// or the end of the file. Returns the end of the blanked range (the closing parenthesis), the scanner left after it.
fn foreign_invocation_end(scanner: &mut Scanner) -> Option<usize> {
    let (_, open) = scanner.next()?;
    if open != Token::Punct(b'(') {
        return None;
    }
    let mut depth = 1usize;
    let mut close_end = 0;
    while depth > 0 {
        let (at, token) = scanner.next()?;
        match token {
            Token::Punct(b'(') => depth += 1,
            Token::Punct(b')') => {
                depth -= 1;
                close_end = at + 1;
            }
            Token::Punct(b'{' | b'}' | b';') | Token::Directive => return None,
            _ => {}
        }
    }
    let after = scanner.i;
    let next = scanner.next();
    let ends = match &next {
        None => true,
        Some((at, token)) => {
            scanner.s[after..*at].contains(&b'\n')
                && match token {
                    Token::Directive | Token::Punct(b'}') | Token::Ident(b"namespace") => true,
                    Token::Ident(b"inline") => next_is_namespace(scanner),
                    // another such invocation (`POP_()` then `PUSH_(…)` on the next line)
                    Token::Ident(name) => foreign_invocation_follows(scanner, name),
                    _ => false,
                }
        }
    };
    scanner.i = after;
    ends.then_some(close_end)
}

/// `name`, just read by the scanner, starts an invocation of a macro the file does not
/// define that no declaration can continue; the scanner is not moved.
fn foreign_invocation_follows(scanner: &Scanner, name: &[u8]) -> bool {
    !is_keyword(name) && foreign_invocation_end(&mut Scanner { s: scanner.s, i: scanner.i }).is_some()
}

/// The token after the scanner's position is `namespace` (after an `inline` just read); the scanner is not moved.
fn next_is_namespace(scanner: &Scanner) -> bool {
    let mut look = Scanner { s: scanner.s, i: scanner.i };
    matches!(look.next(), Some((_, Token::Ident(b"namespace"))))
}

/// the function-like macros of the file every definition of which (in every branch)
/// has an empty replacement or only `__pragma( … )` / `_Pragma( … )` groups.
fn pragma_function_macros(source: &[u8]) -> HashSet<Vec<u8>> {
    let mut verdicts: std::collections::HashMap<Vec<u8>, bool> = std::collections::HashMap::new();
    let mut scanner = Scanner { s: source, i: 0 };
    while let Some((start, token)) = scanner.next() {
        if token != Token::Directive {
            continue;
        }
        let line: Vec<u8> = source[start..scanner.i]
            .split(|b| *b == b'\n')
            .map(|l| l.strip_suffix(b"\\").unwrap_or(l).to_vec())
            .collect::<Vec<_>>()
            .join(&b' ');
        let rest = trim_start(&line[1..]);
        let Some(rest) = rest.strip_prefix(b"define") else { continue };
        if !rest.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            continue;
        }
        let rest = trim_start(rest);
        let name_end = rest.iter().position(|b| !is_ident(*b)).unwrap_or(rest.len());
        if name_end == 0 {
            continue;
        }
        let name = rest[..name_end].to_vec();
        let pragma_only = rest.get(name_end) == Some(&b'(')
            && rest[name_end..].iter().position(|b| *b == b')').is_some_and(|close| {
                let replacement = &rest[name_end + close + 1..];
                let mut tokens = Scanner { s: replacement, i: 0 };
                let mut ok = true;
                while let Some((_, t)) = tokens.next() {
                    if !matches!(t, Token::Ident(b"__pragma" | b"_Pragma"))
                        || tokens.next().map(|(_, t)| t) != Some(Token::Punct(b'('))
                    {
                        ok = false;
                        break;
                    }
                    let mut depth = 1usize;
                    while depth > 0 {
                        match tokens.next().map(|(_, t)| t) {
                            Some(Token::Punct(b'(')) => depth += 1,
                            Some(Token::Punct(b')')) => depth -= 1,
                            Some(_) => {}
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        break;
                    }
                }
                ok
            });
        let verdict = verdicts.entry(name).or_insert(true);
        *verdict = *verdict && pragma_only;
    }
    verdicts.into_iter().filter(|(_, ok)| *ok).map(|(name, _)| name).collect()
}

/// after a pragma-only macro name, `( … )` balanced with no `;`, `{`, `}` or directive
/// inside; the end of the blanked range is after a `;` that follows, else after the closing parenthesis.
fn pragma_invocation_end(scanner: &mut Scanner) -> Option<usize> {
    let (_, open) = scanner.next()?;
    if open != Token::Punct(b'(') {
        return None;
    }
    let mut depth = 1usize;
    let mut close_end = 0;
    while depth > 0 {
        let (at, token) = scanner.next()?;
        match token {
            Token::Punct(b'(') => depth += 1,
            Token::Punct(b')') => {
                depth -= 1;
                close_end = at + 1;
            }
            Token::Punct(b'{' | b'}' | b';') | Token::Directive => return None,
            _ => {}
        }
    }
    let after = scanner.i;
    match scanner.next() {
        Some((at, Token::Punct(b';'))) => Some(at + 1),
        _ => {
            scanner.i = after;
            Some(close_end)
        }
    }
}

/// `namespace`, `namespace a::b`, `inline namespace a`, `extern "C"` before a `{`.
fn opens_namespace(statement: &[Token]) -> bool {
    match statement {
        [Token::Ident(b"extern"), Token::Literal] => true,
        [Token::Ident(b"inline"), rest @ ..] | rest => match rest {
            [Token::Ident(b"namespace"), names @ ..] => names
                .iter()
                .all(|t| matches!(t, Token::Ident(_) | Token::Punct(b':'))),
            _ => false,
        },
    }
}

/// After the macro name: `( … )` balanced, then `;` or the end of the line with no `{` next. Returns the end of the
/// blanked range (after the `;` when present), or None when this is not a statement-level invocation.
fn invocation_end(scanner: &mut Scanner, macros: &HashSet<&[u8]>) -> Option<usize> {
    let (_, open) = scanner.next()?;
    if open != Token::Punct(b'(') {
        return None;
    }
    let mut depth = 1usize;
    let mut close_end = 0;
    while depth > 0 {
        let (at, token) = scanner.next()?;
        match token {
            Token::Punct(b'(') => depth += 1,
            Token::Punct(b')') => {
                depth -= 1;
                close_end = at + 1;
            }
            Token::Punct(b'{' | b'}' | b';') if depth == 1 => {
                // a statement or a body inside the argument list: not a plain invocation
                return None;
            }
            Token::Directive => return None,
            _ => {}
        }
    }
    let after = scanner.i;
    match scanner.next() {
        Some((at, Token::Punct(b';'))) => Some(at + 1),
        Some((_, Token::Punct(b'{'))) => None,
        None => Some(close_end),
        // no `;`: an invocation alone on its line(s), followed by a directive, the end of the scope or another
        // invocation of a macro of the file; before a declaration it is an attribute-like prefix and stays
        Some((at, next)) if scanner.s[after..at].contains(&b'\n')
            && match next {
                Token::Directive | Token::Punct(b'}') => true,
                // no declaration continues with a namespace definition
                Token::Ident(b"namespace") => true,
                Token::Ident(b"inline") => next_is_namespace(scanner),
                Token::Ident(name) => macros.contains(name) || foreign_invocation_follows(scanner, name),
                _ => false,
            } =>
        {
            scanner.i = after;
            Some(close_end)
        }
        Some(_) => None,
    }
}

/// the kind of a blanked class-body form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MacroKind {
    /// a whole template parameter `M(…)` of a member template
    Parameter,
    /// an identifier before a type keyword at the start of a member declaration
    Specifier,
}

/// a macro form blanked in a class body (its name, kind and first byte).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlankedMacro {
    pub name: String,
    pub kind: MacroKind,
    pub start: usize,
}

impl BlankedMacro {
    /// the 1-based line of the form in `source` (offsets are unchanged by the blanking)
    pub(crate) fn line(&self, source: &[u8]) -> usize {
        source[..self.start.min(source.len())].iter().filter(|b| **b == b'\n').count() + 1
    }
}

/// the macros a file defines, by kind of replacement list.
#[derive(Debug, Default, Clone)]
pub(crate) struct MacroDefinitions {
    /// function-like macros whose replacement has no `;`, `{`, `}`
    pub parameter: std::collections::BTreeSet<String>,
    /// object-like macros whose replacement is empty or only closed-list specifiers and attributes
    pub specifier: std::collections::BTreeSet<String>,
    /// every other definition
    pub other: std::collections::BTreeSet<String>,
}

/// the closed list of the tokens of a specifier-safe replacement (with the attribute
/// forms `[[…]]`, `__attribute__((…))`, `__declspec(…)`).
const SPECIFIER_TOKENS: [&[u8]; 10] = [
    b"constexpr",
    b"consteval",
    b"constinit",
    b"inline",
    b"static",
    b"virtual",
    b"explicit",
    b"noexcept",
    b"__forceinline",
    b"__inline",
];

/// `#define LIB_BEGIN namespace lib { inline namespace v2 {`: the inline namespaces macros open, by their whole name.
pub(crate) fn inline_namespaces_of_macros(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !source.contains("inline namespace") {
        return out;
    }
    let bytes = source.as_bytes();
    let mut scanner = Scanner { s: bytes, i: 0 };
    while let Some((start, token)) = scanner.next() {
        if token != Token::Directive {
            continue;
        }
        let line = String::from_utf8_lossy(&bytes[start..scanner.i]).replace("\\\n", " ").replace('{', " { ").replace('}', " } ");
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.first().is_none_or(|w| !w.starts_with('#')) || !words.iter().take(2).any(|w| w.trim_start_matches('#') == "define") {
            continue;
        }
        let mut open: Vec<&str> = Vec::new();
        for (i, word) in words.iter().enumerate() {
            match *word {
                "}" => { open.pop(); }
                "namespace" if words.get(i + 2) == Some(&"{") => {
                    open.push(words[i + 1]);
                    if i > 0 && words[i - 1] == "inline" && open.len() > 1 {
                        out.push(open.join("::"));
                    }
                }
                _ => {}
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// the `#define`s of the file, classified by their replacement list.
pub(crate) fn macro_definitions(source: &str) -> MacroDefinitions {
    let bytes = source.as_bytes();
    let mut out = MacroDefinitions::default();
    let mut scanner = Scanner { s: bytes, i: 0 };
    while let Some((start, token)) = scanner.next() {
        if token != Token::Directive {
            continue;
        }
        // the logical line, continuations joined
        let line: Vec<u8> = bytes[start..scanner.i]
            .split(|b| *b == b'\n')
            .map(|l| l.strip_suffix(b"\\").unwrap_or(l).to_vec())
            .collect::<Vec<_>>()
            .join(&b' ');
        let rest = trim_start(&line[1..]);
        let Some(rest) = rest.strip_prefix(b"define") else { continue };
        if !rest.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            continue;
        }
        let rest = trim_start(rest);
        let end = rest.iter().position(|b| !is_ident(*b)).unwrap_or(rest.len());
        if end == 0 {
            continue;
        }
        let name = String::from_utf8_lossy(&rest[..end]).into_owned();
        let mut tokens = Vec::new();
        let mut inner = Scanner { s: &rest[end..], i: 0 };
        if rest.get(end) == Some(&b'(') {
            // function-like: skip the parameter list
            let mut depth = 0usize;
            while let Some((_, t)) = inner.next() {
                match t {
                    Token::Punct(b'(') => depth += 1,
                    Token::Punct(b')') => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            while let Some((_, t)) = inner.next() {
                tokens.push(t);
            }
            let safe = !tokens.iter().any(|t| matches!(t, Token::Punct(b';' | b'{' | b'}') | Token::Directive));
            (if safe { &mut out.parameter } else { &mut out.other }).insert(name);
            continue;
        }
        while let Some((_, t)) = inner.next() {
            tokens.push(t);
        }
        (if specifier_safe(&tokens) { &mut out.specifier } else { &mut out.other }).insert(name);
    }
    out
}

/// a `#define` of the file as a symbol: its name, form, parameters and lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MacroSymbol {
    pub name: String,
    /// `#define NAME(` (no space before the parenthesis)
    pub function_like: bool,
    /// the parameters of a function-like macro (`...` included)
    pub parameters: Vec<String>,
    pub line_start: usize,
    /// the last line of the directive (continuations included)
    pub line_end: usize,
    /// the braces of the replacement list
    /// (`open:N`, `open:`, `close`, `macro:NAME`, parameters as `#k`, or `unknown`); None without braces or with
    /// braces balanced in the list
    pub brace_effect: Option<Vec<String>>,
    /// the identifier an object-like macro expands to (`pybind11` for
    /// `pybind11 __attribute__((…))`)
    pub identifier: Option<String>,
    /// see [`macro_call`]
    pub call: Option<String>,
    /// the replacement list, and the conditions the definition is written under
    pub body: Option<String>,
    /// the text of a macro without parameters that may be a constant (`1024`, `(PAGE * 2)`)
    pub value: Option<String>,
    pub conditions: Vec<(String, bool)>,
}

impl MacroSymbol {
    /// `#define NAME` or `#define NAME(a, b)`, the replacement list left out
    pub fn signature(&self) -> String {
        if self.function_like {
            format!("#define {}({})", self.name, self.parameters.join(", "))
        } else {
            format!("#define {}", self.name)
        }
    }

    /// The conditions as `cpp_conditions` holds them; empty without any.
    pub fn conditions_text(&self) -> String {
        if self.conditions.is_empty() { String::new() } else { serde_json::json!([self.conditions]).to_string() }
    }
}

/// `f` of `#define NAME(a, ...) ns::f(…)`.
fn macro_call(replacement: &[u8]) -> Option<String> {
    let body = String::from_utf8_lossy(replacement).replace('\\', " ");
    let body = body.trim();
    let open = body.find('(')?;
    let called = body[..open].trim();
    let mut depth = 0i32;
    let closes = body[open..].char_indices().find_map(|(i, c)| {
        depth += match c { '(' => 1, ')' => -1, _ => 0 };
        (depth == 0).then_some(open + i + 1)
    })?;
    (closes == body.len() && !called.is_empty() && called.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':'))).then(|| called.to_owned())
}

/// The conditions in force after the directive `rest` (without its `#`): `#if A`, `#else` after it is `A` not taken.
fn branch(rest: &str, groups: &mut Vec<Vec<(String, bool)>>) {
    let word: String = rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    let text = String::from_utf8_lossy(rest[word.len()..].split("//").next().unwrap_or("").as_bytes()).split_whitespace().collect::<Vec<_>>().join(" ");
    let condition = match word.as_str() {
        "if" | "elif" => (text, true),
        "ifdef" | "elifdef" => (format!("defined({text})"), true),
        "ifndef" | "elifndef" => (format!("defined({text})"), false),
        "else" => (String::new(), true),
        "endif" => {
            groups.pop();
            return;
        }
        _ => return,
    };
    if word.starts_with("if") {
        groups.push(vec![condition]);
        return;
    }
    // (the branches before are not taken)
    let Some(group) = groups.last_mut() else { return };
    if let Some(last) = group.last_mut() {
        last.1 = !last.1;
    }
    if word != "else" {
        group.push(condition);
    }
}

/// every `#define` directive of the source (comments and literals skipped by the scanner,
/// `\` continuations joined), in source order.
pub(crate) fn macro_symbols(source: &str) -> Vec<MacroSymbol> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    // per open `#if` group: the conditions of its branch
    let mut groups: Vec<Vec<(String, bool)>> = Vec::new();
    let mut scanner = Scanner { s: bytes, i: 0 };
    // lines counted incrementally: (byte offset, line number of that offset)
    let mut counted = (0usize, 1usize);
    let mut line_of = |at: usize| -> usize {
        let (from, line) = counted;
        let line = line + bytes[from..at].iter().filter(|b| **b == b'\n').count();
        counted = (at, line);
        line
    };
    while let Some((start, token)) = scanner.next() {
        if token != Token::Directive {
            continue;
        }
        let end = scanner.i;
        let line: Vec<u8> = bytes[start..end]
            .split(|b| *b == b'\n')
            .map(|l| l.strip_suffix(b"\\").unwrap_or(l).to_vec())
            .collect::<Vec<_>>()
            .join(&b' ');
        let rest = trim_start(&line[1..]);
        let Some(rest) = rest.strip_prefix(b"define") else {
            branch(&String::from_utf8_lossy(rest), &mut groups);
            continue;
        };
        if !rest.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            continue;
        }
        let rest = trim_start(rest);
        let name_end = rest.iter().position(|b| !is_ident(*b)).unwrap_or(rest.len());
        if name_end == 0 || rest[0].is_ascii_digit() {
            continue;
        }
        let name = String::from_utf8_lossy(&rest[..name_end]).into_owned();
        let function_like = rest.get(name_end) == Some(&b'(');
        let mut parameters = Vec::new();
        let mut replacement = &rest[name_end..];
        if function_like {
            let list = &rest[name_end + 1..];
            let close = list.iter().position(|b| *b == b')').unwrap_or(list.len());
            parameters = String::from_utf8_lossy(&list[..close])
                .split(',')
                .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|p| !p.is_empty())
                .collect();
            replacement = list.get(close + 1..).unwrap_or(&[]);
        }
        // function-like macros too, their parameters by position
        let brace_effect = brace_effect(replacement, function_like.then_some(parameters.as_slice()));
        let identifier = (!function_like).then(|| identifier_value(replacement)).flatten();
        let call = function_like.then(|| macro_call(replacement)).flatten();
        let line_start = line_of(start);
        let line_end = line_of(end);
        let body = expansion::body(replacement, function_like);
        let written = String::from_utf8_lossy(replacement).split("//").next().unwrap_or("").replace('\\', " ").split_whitespace().collect::<Vec<_>>().join(" ");
        let value = (!function_like && !written.is_empty() && written.len() <= 80 && written.chars().all(|c| c.is_ascii_alphanumeric() || " _'()+-*/%<>=!&|:.".contains(c))
            && written.chars().any(|c| c.is_ascii_digit())).then_some(written);
        // (`#ifndef NAME` around its own definition is no condition)
        let own = [format!("defined({name})"), format!("defined {name}")];
        let conditions = groups.iter().flatten().filter(|(text, taken)| *taken || !own.contains(text)).cloned().collect();
        out.push(MacroSymbol { name, function_like, parameters, line_start, line_end, brace_effect, identifier, call, body, value, conditions });
    }
    out
}

/// the braces of a replacement list made
/// only of `namespace N {` (`N::M`, `inline namespace N {`, anonymous), `export {`, `extern "…" {`, `}` and references
/// to other macros (`NAME`, `NAME(…)` without braces: `macro:NAME`; `_Pragma(…)`/`__pragma(…)` leave no entry): one
/// `open:N` / `open:` / `close` per brace. In a function-like macro (`parameters`) a namespace segment naming the
/// parameter `k` is `#k`; a parameter anywhere else, `__VA_ARGS__`, `__VA_OPT__`, `#`, `##` are not read. None without
/// braces or (other forms) with braces balanced in the list; `unknown` otherwise.
fn brace_effect(list: &[u8], parameters: Option<&[String]>) -> Option<Vec<String>> {
    let mut scanner = Scanner { s: list, i: 0 };
    let mut tokens = Vec::new();
    while let Some((_, token)) = scanner.next() {
        tokens.push(token);
    }
    if !tokens.iter().any(|t| matches!(t, Token::Punct(b'{' | b'}'))) {
        return None;
    }
    let parameter = |word: &[u8]| {
        parameters.and_then(|list| list.iter().position(|p| p.as_bytes() == word))
    };
    let variadic = |word: &[u8]| matches!(word, b"__VA_ARGS__" | b"__VA_OPT__");
    match read_brace_effect(&tokens, &parameter, &variadic) {
        Some(out) => Some(out),
        None => {
            // braces balanced in the list itself leave the braces around the site unchanged
            let mut depth = 0i64;
            for t in &tokens {
                match t {
                    Token::Punct(b'{') => depth += 1,
                    Token::Punct(b'}') => {
                        depth -= 1;
                        if depth < 0 {
                            return Some(vec!["unknown".to_owned()]);
                        }
                    }
                    _ => {}
                }
            }
            if depth == 0 {
                None
            } else {
                Some(vec!["unknown".to_owned()])
            }
        }
    }
}

/// The index after the balanced `( … )` starting at `tokens[at]`, None when it does not close or holds a brace.
fn balanced_parentheses(tokens: &[Token], at: usize) -> Option<usize> {
    if tokens.get(at) != Some(&Token::Punct(b'(')) {
        return None;
    }
    let mut depth = 0usize;
    for (j, t) in tokens.iter().enumerate().skip(at) {
        match t {
            Token::Punct(b'(') => depth += 1,
            Token::Punct(b')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(j + 1);
                }
            }
            Token::Punct(b'{' | b'}') | Token::Directive => return None,
            _ => {}
        }
    }
    None
}

/// The entries of P1' for a list read entirely, None for any other form.
fn read_brace_effect(
    tokens: &[Token],
    parameter: &dyn Fn(&[u8]) -> Option<usize>,
    variadic: &dyn Fn(&[u8]) -> bool,
) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Punct(b'}') => {
                out.push("close".to_owned());
                i += 1;
            }
            Token::Ident(b"export") if tokens.get(i + 1) == Some(&Token::Punct(b'{')) => {
                out.push("open:".to_owned());
                i += 2;
            }
            Token::Ident(b"extern")
                if tokens.get(i + 1) == Some(&Token::Literal) && tokens.get(i + 2) == Some(&Token::Punct(b'{')) =>
            {
                out.push("open:".to_owned());
                i += 3;
            }
            Token::Ident(b"inline" | b"namespace") => {
                let mut j = i + usize::from(tokens[i] == Token::Ident(b"inline"));
                if tokens.get(j) != Some(&Token::Ident(b"namespace")) {
                    return None;
                }
                j += 1;
                // segments separated by `::` (`a::inline b` of C++20 reads as `a::b`)
                let mut name = String::new();
                let mut expect_segment = true;
                loop {
                    match tokens.get(j) {
                        Some(Token::Ident(b"inline")) if expect_segment && !name.is_empty() => j += 1,
                        Some(Token::Ident(word)) if expect_segment && !is_keyword(word) && !variadic(word) => {
                            match parameter(word) {
                                Some(k) => name.push_str(&format!("#{k}")),
                                None => name.push_str(&String::from_utf8_lossy(word)),
                            }
                            expect_segment = false;
                            j += 1;
                        }
                        Some(Token::Punct(b':'))
                            if !expect_segment && tokens.get(j + 1) == Some(&Token::Punct(b':')) =>
                        {
                            name.push_str("::");
                            expect_segment = true;
                            j += 2;
                        }
                        Some(Token::Punct(b'{')) if !expect_segment || name.is_empty() => {
                            j += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                out.push(format!("open:{name}"));
                i = j;
            }
            // pragma operators: no entry
            Token::Ident(b"_Pragma" | b"__pragma") => i = balanced_parentheses(tokens, i + 1)?,
            // a reference to another macro, checked by the server
            Token::Ident(word) if !is_keyword(word) && parameter(word).is_none() && !variadic(word) => {
                out.push(format!("macro:{}", String::from_utf8_lossy(word)));
                i += 1;
                if tokens.get(i) == Some(&Token::Punct(b'(')) {
                    i = balanced_parentheses(tokens, i)?;
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// a replacement list made of one identifier, not a keyword, optionally followed
/// by `__attribute__((…))` groups: that identifier.
fn identifier_value(list: &[u8]) -> Option<String> {
    let mut scanner = Scanner { s: list, i: 0 };
    let mut tokens = Vec::new();
    while let Some((_, token)) = scanner.next() {
        tokens.push(token);
    }
    let Some(Token::Ident(word)) = tokens.first() else { return None };
    if is_keyword(word) || word.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut i = 1;
    while i < tokens.len() {
        if tokens[i] != Token::Ident(b"__attribute__") {
            return None;
        }
        i = balanced_parentheses(&tokens, i + 1)?;
    }
    Some(String::from_utf8_lossy(word).into_owned())
}

/// an element of a chain of identifiers that
/// starts its line, where an object-like macro (or, with `args`, a function-like one) may open or close braces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MacroSite {
    pub name: String,
    pub line: usize,
    /// the textual braces open around it (preprocessor groups follow their first branch)
    pub depth: usize,
    /// in a branch after the first of a preprocessor group
    pub later_branch: bool,
    /// the token before it is the previous site (the grammar may read a run of them as one declaration's head)
    pub follows: bool,
    /// the arguments of a function-like invocation (`a`, `a::b`, or `?`)
    pub args: Option<Vec<String>>,
    /// the byte offset of the identifier (not in the entry)
    pub at: usize,
    /// the first line of the declaration whose head (before its declarator, name or body)
    /// the parse puts the site in, when that declaration starts on an earlier line
    pub head: Option<usize>,
}

impl MacroSite {
    /// `NAME|line|depth|branch|follows`, `|(a,b)` for an invocation, `|hL` for a site in the head of a declaration
    /// starting at line `L`: the `CodeFile` property entry
    pub fn entry(&self) -> String {
        let mut entry = format!(
            "{}|{}|{}|{}|{}",
            self.name,
            self.line,
            self.depth,
            u8::from(self.later_branch),
            u8::from(self.follows)
        );
        if let Some(args) = &self.args {
            entry.push_str(&format!("|({})", args.join(",")));
        }
        if let Some(head) = self.head {
            entry.push_str(&format!("|h{head}"));
        }
        entry
    }
}

/// An element of a chain: the identifier's start, its name, the end of the element, the arguments.
type ChainItem = (usize, String, usize, Option<Vec<String>>);

/// an argument as written when it is an identifier or `a::b` (whitespace dropped),
/// `?` otherwise, empty when empty.
fn simple_argument(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut expect_segment = true;
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Ident(word) if expect_segment && !is_keyword(word) => {
                out.push_str(&String::from_utf8_lossy(word));
                expect_segment = false;
                i += 1;
            }
            Token::Punct(b':') if !expect_segment && tokens.get(i + 1) == Some(&Token::Punct(b':')) => {
                out.push_str("::");
                expect_segment = true;
                i += 2;
            }
            _ => return "?".to_owned(),
        }
    }
    if expect_segment && !out.is_empty() {
        return "?".to_owned();
    }
    out
}

/// the chain starting at the identifier at `start` (the first token of its line):
/// identifiers, not keywords, each optionally followed by balanced `( … )` without braces, `;` or directives, on one
/// line; it holds when the next token is on a later line (or there is none), a `}` or a keyword. Returns the elements
/// and the end of the last one.
fn chain(bytes: &[u8], start: usize) -> Option<(Vec<ChainItem>, usize)> {
    let mut look = Scanner { s: bytes, i: start };
    let mut items: Vec<ChainItem> = Vec::new();
    let mut current = look.next();
    loop {
        let (at, name) = match current {
            Some((at, Token::Ident(word))) if !is_keyword(word) => (at, String::from_utf8_lossy(word).into_owned()),
            _ => return None,
        };
        let mut end = look.i;
        let mut args = None;
        let mut following = look.next();
        if let Some((_, Token::Punct(b'('))) = following {
            let mut depth = 1usize;
            let mut parts: Vec<Vec<Token>> = Vec::new();
            let mut part: Vec<Token> = Vec::new();
            loop {
                match look.next() {
                    None | Some((_, Token::Punct(b'{' | b'}' | b';'))) | Some((_, Token::Directive)) => return None,
                    Some((_, Token::Punct(b'('))) => {
                        depth += 1;
                        part.push(Token::Punct(b'('));
                    }
                    Some((_, Token::Punct(b')'))) => {
                        depth -= 1;
                        if depth == 0 {
                            parts.push(std::mem::take(&mut part));
                            break;
                        }
                        part.push(Token::Punct(b')'));
                    }
                    Some((_, Token::Punct(b','))) if depth == 1 => parts.push(std::mem::take(&mut part)),
                    Some((_, t)) => part.push(t),
                }
            }
            end = look.i;
            args = Some(if parts.len() == 1 && parts[0].is_empty() {
                Vec::new()
            } else {
                parts.iter().map(|p| simple_argument(p)).collect()
            });
            following = look.next();
        }
        items.push((at, name, end, args));
        match following {
            None => return Some((items, end)),
            Some((next_at, token)) => {
                if bytes[end..next_at].contains(&b'\n') {
                    return Some((items, end));
                }
                match token {
                    Token::Punct(b'}') => return Some((items, end)),
                    Token::Ident(word) if is_keyword(word) => return Some((items, end)),
                    Token::Ident(_) => current = Some((next_at, token)),
                    _ => return None,
                }
            }
        }
    }
}

/// every element of a chain of identifiers
/// starting its line ([`chain`]): where a macro may open or close braces (the preprocessor expands an object-like macro
/// wherever it appears; the chain only bounds the list). Comments, literals and directives are skipped by the scanner
/// of.
pub(crate) fn macro_sites(source: &str) -> Vec<MacroSite> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut scanner = Scanner { s: bytes, i: 0 };
    let mut depth = 0usize;
    // per open group: the depth at its `#if`, the depth at the end of its first branch, in a later branch
    let mut groups: Vec<(usize, Option<usize>, bool)> = Vec::new();
    // the end of the previous token
    let mut previous: Option<usize> = None;
    // the end of the last site
    let mut previous_site: Option<usize> = None;
    let mut counted = (0usize, 1usize);
    while let Some((at, token)) = scanner.next() {
        let end = scanner.i;
        match &token {
            Token::Directive => {
                let directive = trim_start(&bytes[at + 1..end]);
                let word = &directive[..directive.iter().position(|b| !is_ident(*b)).unwrap_or(directive.len())];
                match word {
                    b"if" | b"ifdef" | b"ifndef" => groups.push((depth, None, false)),
                    b"elif" | b"elifdef" | b"elifndef" | b"else" => {
                        if let Some((opened, first, later)) = groups.last_mut() {
                            first.get_or_insert(depth);
                            depth = *opened;
                            *later = true;
                        }
                    }
                    b"endif" => {
                        if let Some((_, Some(first), _)) = groups.pop() {
                            depth = first;
                        }
                    }
                    _ => {}
                }
            }
            Token::Punct(b'{') => depth += 1,
            Token::Punct(b'}') => depth = depth.saturating_sub(1),
            Token::Ident(name) if !is_keyword(name) => {
                // a line break after the previous token (an unterminated literal ends with its line break) and before
                // this one: only the gap is read, linear in the source also for a 1 MiB single-line file
                let first_of_line =
                    previous.is_none_or(|previous_end| bytes[previous_end.saturating_sub(1)..at].contains(&b'\n'));
                if first_of_line {
                    if let Some((items, chain_end)) = chain(bytes, at) {
                        let later_branch = groups.iter().any(|(_, _, later)| *later);
                        for (k, (item_at, name, item_end, args)) in items.into_iter().enumerate() {
                            // the token just before is the previous site (`FMT_END_EXPORT` then `FMT_END_NAMESPACE`)
                            let follows = k > 0 || previous.is_some_and(|previous_end| previous_site == Some(previous_end));
                            let (from, line) = counted;
                            let line = line + bytes[from..item_at].iter().filter(|b| **b == b'\n').count();
                            counted = (item_at, line);
                            out.push(MacroSite { name, line, depth, later_branch, follows, args, at: item_at, head: None });
                            previous_site = Some(item_end);
                        }
                        scanner.i = chain_end;
                        previous = Some(chain_end);
                        continue;
                    }
                }
            }
            _ => {}
        }
        previous = Some(end);
    }
    out
}

/// where a declaration's head ends: its declarator (functions, declarations), its name or
/// body (classes, enums), the head of the declaration a template introduces; None for other nodes.
fn head_end(n: tree_sitter::Node) -> Option<usize> {
    match n.kind() {
        "function_definition" | "declaration" | "field_declaration" => {
            Some(n.child_by_field_name("declarator").map_or(n.end_byte(), |d| d.start_byte()))
        }
        "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => Some(
            n.child_by_field_name("name").or_else(|| n.child_by_field_name("body")).map_or(n.end_byte(), |d| d.start_byte()),
        ),
        "template_declaration" => {
            let mut c = n.walk();
            let inner = n.named_children(&mut c).filter_map(head_end).last();
            inner
        }
        _ => None,
    }
}

/// every site the parse puts in the head of a declaration that starts on an earlier line
/// (`FMT_PRAGMA(x)` + `FMT_END_NAMESPACE` + `int g() {…}` read as one definition) gets that declaration's first line:
/// the declaration really starts after the site. Bodies (statements, members, namespace bodies) end the search; a
/// head holding `;` or a brace before the site is error recovery, not a head.
pub(crate) fn mark_site_heads(sites: &mut [MacroSite], tree: &tree_sitter::Tree, source: &[u8]) {
    for site in sites.iter_mut() {
        let mut node = tree.root_node().descendant_for_byte_range(site.at, site.at + 1);
        let mut found = None;
        while let Some(n) = node {
            if matches!(
                n.kind(),
                "compound_statement" | "field_declaration_list" | "declaration_list" | "translation_unit"
                    | "enumerator_list" | "initializer_list"
            ) {
                break;
            }
            // a head made of specifiers and invocations: no `;` or brace before the site (error recovery may
            // stretch a declaration over whole statements)
            if n.start_byte() < site.at
                && head_end(n).is_some_and(|end| site.at < end)
                && !source.get(n.start_byte()..site.at).is_some_and(|text| text.iter().any(|b| matches!(b, b';' | b'{' | b'}')))
            {
                found = Some(n);
            }
            node = n.parent();
        }
        site.head = found.map(|n| n.start_position().row + 1).filter(|line| *line < site.line);
    }
}

/// the named namespaces of a source by a lexical scan of the braces
/// (comments, literals and directives skipped by the scanner), outermost first (`a::b`); anonymous namespaces,
/// `extern "C"` and every other brace add no segment. It does not depend on the parse tree, so it holds where error
/// recovery loses a `namespace_definition`. Preprocessor groups follow their first branch: the braces of a later
/// branch start again from the state at the `#if`, and after the `#endif` the state at the end of the first branch
/// holds (a namespace opened in two alternative branches counts once).
pub(crate) struct LexicalNamespaces {
    /// (first byte offset, namespace) in increasing offsets; the namespace holds up to the next entry
    transitions: Vec<(usize, String)>,
}

/// An open preprocessor group: the brace stack at its `#if`, and at the end of its first branch once that ended.
type Group = (Vec<Option<String>>, Option<Vec<Option<String>>>);

impl LexicalNamespaces {
    pub(crate) fn scan(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut transitions: Vec<(usize, String)> = Vec::new();
        let mut stack: Vec<Option<String>> = Vec::new();
        let mut groups: Vec<Group> = Vec::new();
        // the name being read after `namespace`, None outside a namespace head
        let mut head: Option<String> = None;
        let mut scanner = Scanner { s: bytes, i: 0 };
        let path = |stack: &Vec<Option<String>>| {
            stack.iter().flatten().filter(|n| !n.is_empty()).cloned().collect::<Vec<_>>().join("::")
        };
        let mut current = String::new();
        while let Some((at, token)) = scanner.next() {
            if token == Token::Directive {
                let directive = trim_start(&bytes[at + 1..scanner.i]);
                let word = &directive[..directive.iter().position(|b| !is_ident(*b)).unwrap_or(directive.len())];
                match word {
                    b"if" | b"ifdef" | b"ifndef" => groups.push((stack.clone(), None)),
                    b"elif" | b"elifdef" | b"elifndef" | b"else" => {
                        if let Some((opened, first)) = groups.last_mut() {
                            first.get_or_insert_with(|| stack.clone());
                            stack = opened.clone();
                        }
                    }
                    b"endif" => {
                        if let Some((_, Some(first))) = groups.pop() {
                            stack = first;
                        }
                    }
                    _ => {}
                }
            } else if let Some(name) = head.as_mut() {
                match token {
                    Token::Ident(b"inline") if name.is_empty() => {}
                    Token::Ident(word) => name.push_str(&String::from_utf8_lossy(word)),
                    Token::Punct(b':') => name.push(':'),
                    Token::Punct(b'{') => stack.push(head.take()),
                    _ => head = None,
                }
            } else {
                match token {
                    Token::Ident(b"namespace") => head = Some(String::new()),
                    Token::Punct(b'{') => stack.push(None),
                    Token::Punct(b'}') => {
                        stack.pop();
                    }
                    _ => {}
                }
            }
            let now = path(&stack);
            if now != current {
                transitions.push((at + 1, now.clone()));
                current = now;
            }
        }
        Self { transitions }
    }

    /// every namespace the scan sees (`a::b`), with repetitions.
    pub(crate) fn namespaces(&self) -> impl Iterator<Item = &str> {
        self.transitions.iter().map(|(_, namespace)| namespace.as_str()).filter(|namespace| !namespace.is_empty())
    }

    /// The namespace of a declaration starting at `offset` (the state after the tokens before it).
    pub(crate) fn at(&self, offset: usize) -> &str {
        let index = self.transitions.partition_point(|(start, _)| *start <= offset);
        index.checked_sub(1).map_or("", |i| self.transitions[i].1.as_str())
    }
}


/// a replacement made only of the closed list of specifiers and attribute forms.
fn specifier_safe(tokens: &[Token]) -> bool {
    // a balanced group from `tokens[at]` (an opening `(` or `[`): the index after it
    let group = |at: usize| -> Option<usize> {
        let mut depth = 0isize;
        for (j, t) in tokens.iter().enumerate().skip(at) {
            match t {
                Token::Punct(b'(' | b'[') => depth += 1,
                Token::Punct(b')' | b']') => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(j + 1);
                    }
                }
                Token::Punct(b';' | b'{' | b'}') | Token::Directive => return None,
                _ => {}
            }
        }
        None
    };
    let mut i = 0;
    while i < tokens.len() {
        let next = match &tokens[i] {
            Token::Ident(word) if SPECIFIER_TOKENS.contains(word) => Some(i + 1),
            Token::Ident(b"__attribute__" | b"__declspec") if tokens.get(i + 1) == Some(&Token::Punct(b'(')) => {
                group(i + 1)
            }
            Token::Punct(b'[') if tokens.get(i + 1) == Some(&Token::Punct(b'[')) => group(i),
            _ => None,
        };
        match next {
            Some(n) => i = n,
            None => return false,
        }
    }
    true
}

/// decl-specifier keywords that are not types, part of a specifier run.
const NON_TYPE_SPECIFIERS: [&[u8]; 9] =
    [b"static", b"inline", b"constexpr", b"consteval", b"constinit", b"virtual", b"explicit", b"friend", b"mutable"];
/// the type keywords that end a specifier run.
const TYPE_KEYWORDS: [&[u8]; 15] = [
    b"void", b"bool", b"char", b"char8_t", b"char16_t", b"char32_t", b"wchar_t", b"short", b"int", b"long",
    b"signed", b"unsigned", b"float", b"double", b"auto",
];
/// The other C++ keywords: never a macro candidate of a specifier run.
const KEYWORDS: [&[u8]; 59] = [
    b"alignas", b"alignof", b"and", b"and_eq", b"asm", b"bitand", b"bitor", b"break", b"case", b"catch", b"class",
    b"co_await", b"co_return", b"co_yield", b"compl", b"concept", b"const", b"const_cast", b"continue", b"decltype",
    b"default", b"delete", b"do", b"dynamic_cast", b"else", b"enum", b"export", b"extern", b"false", b"for", b"goto",
    b"if", b"namespace", b"new", b"not", b"not_eq", b"noexcept", b"nullptr", b"operator", b"or", b"or_eq", b"private",
    b"protected", b"public", b"register", b"reinterpret_cast", b"requires", b"return", b"sizeof", b"static_assert",
    b"static_cast", b"struct", b"switch", b"template", b"this", b"typedef", b"typename", b"union", b"using",
];

/// in the class bodies (not local to a function) where `tree` has errors, the
/// member-level macro forms are blanked: a whole template parameter `M(…)` of a member template becomes `int` and
/// spaces, the identifiers of a specifier run ending with a type keyword become spaces; only forms whose range
/// holds an `ERROR`/`MISSING` node. Offsets, lines and columns unchanged. None when nothing is blanked.
pub(crate) fn blank_class_member_macros(source: &str, tree: &tree_sitter::Tree) -> Option<(String, Vec<BlankedMacro>)> {
    let bytes = source.as_bytes();
    let mut bodies = Vec::new();
    class_bodies(tree.root_node(), &mut bodies);
    let mut found: Vec<(BlankedMacro, usize)> = Vec::new();
    for (body, errors) in bodies {
        let has_error = |start: usize, end: usize| errors.iter().any(|&(s, e)| s <= end && e >= start);
        member_forms(bytes, body, &has_error, &mut found);
        bare_macro_lines(bytes, body, &has_error, &mut found);
    }
    // also in a body without errors, a bare macro line before an access label
    let mut clean = Vec::new();
    all_class_bodies(tree.root_node(), &mut clean);
    for body in clean {
        bare_macro_lines(bytes, body, &|_, _| false, &mut found);
    }
    found.sort_by_key(|(form, _)| form.start);
    found.dedup_by_key(|(form, _)| form.start);
    let mut out = bytes.to_vec();
    let mut blanked = Vec::new();
    for (form, end) in found {
        let range = &mut out[form.start..end];
        if form.kind == MacroKind::Parameter {
            // `int` on the first line of the form
            if range.len() < 3 || range[..3].iter().any(|b| *b == b'\n' || *b == b'\r') {
                continue;
            }
            range[..3].copy_from_slice(b"int");
            for b in &mut range[3..] {
                if *b != b'\n' && *b != b'\r' {
                    *b = b' ';
                }
            }
        } else {
            range.fill(b' ');
        }
        blanked.push(form);
    }
    if blanked.is_empty() {
        return None;
    }
    // only ASCII bytes were replaced, at token boundaries
    String::from_utf8(out).ok().map(|text| (text, blanked))
}

/// the uses `FIELD(int, size)` in the body of a class the parser did not read as one, blanked (offsets
/// unchanged): a name, arguments and no `;` are no member of any class. None when no class is lost.
pub(crate) fn blank_uses_of_lost_classes(source: &str, tree: &tree_sitter::Tree, uses: &[expansion::MacroUse]) -> Option<(String, Vec<BlankedMacro>)> {
    if !tree.root_node().has_error() {
        return None;
    }
    let mut out = source.as_bytes().to_vec();
    let mut forms = Vec::new();
    for u in uses.iter().filter(|u| u.body.is_none() && u.arguments.is_some() && u.block.is_none()) {
        let Some(class) = u.class else { continue };
        let mut node = tree.root_node().descendant_for_byte_range(class, class);
        while node.is_some_and(|n| n.start_byte() == class && !matches!(n.kind(), "class_specifier" | "struct_specifier" | "union_specifier")) {
            node = node.and_then(|n| n.parent());
        }
        if node.is_some_and(|n| n.start_byte() == class && n.child_by_field_name("body").is_some_and(|b| b.end_byte() >= u.end)) {
            continue;
        }
        let Some(range) = out.get_mut(u.start..u.end) else { continue };
        // (already blanked by another rule)
        if range.first().is_none_or(u8::is_ascii_whitespace) {
            continue;
        }
        range.iter_mut().filter(|b| !matches!(**b, b'\n' | b'\r')).for_each(|b| *b = b' ');
        forms.push(BlankedMacro { name: u.name.clone(), kind: MacroKind::Specifier, start: u.start });
    }
    if forms.is_empty() {
        return None;
    }
    String::from_utf8(out).ok().map(|text| (text, forms))
}

/// every class body outside functions.
fn all_class_bodies(n: tree_sitter::Node, out: &mut Vec<(usize, usize)>) {
    if matches!(n.kind(), "function_definition" | "compound_statement" | "lambda_expression") {
        return;
    }
    if n.kind() == "field_declaration_list" {
        out.push((n.start_byte(), n.end_byte()));
    }
    let mut c = n.walk();
    for child in n.children(&mut c) {
        all_class_bodies(child, out);
    }
}

/// The class bodies with errors outside functions, with the byte ranges of their `ERROR`/`MISSING` nodes.
type ClassBody = ((usize, usize), Vec<(usize, usize)>);
fn class_bodies(n: tree_sitter::Node, out: &mut Vec<ClassBody>) {
    if matches!(n.kind(), "function_definition" | "compound_statement" | "lambda_expression") {
        return;
    }
    if n.kind() == "field_declaration_list" && n.has_error() {
        let mut errors = Vec::new();
        error_ranges(n, &mut errors);
        out.push(((n.start_byte(), n.end_byte()), errors));
    }
    let mut c = n.walk();
    for child in n.children(&mut c) {
        class_bodies(child, out);
    }
}

fn error_ranges(n: tree_sitter::Node, out: &mut Vec<(usize, usize)>) {
    if n.is_error() || n.is_missing() {
        out.push((n.start_byte(), n.end_byte()));
        return;
    }
    if !n.has_error() {
        return;
    }
    let mut c = n.walk();
    for child in n.children(&mut c) {
        error_ranges(child, out);
    }
}

/// The end of a token starting at `at`.
fn token_end(at: usize, token: &Token) -> usize {
    at + match token {
        Token::Ident(w) => w.len(),
        _ => 1,
    }
}

/// `M(…)` from `tokens[j]` followed by `,` or `>`: the index of its `)`.
fn parameter_macro(tokens: &[(usize, Token)], j: usize) -> Option<usize> {
    if !matches!(tokens.get(j)?.1, Token::Ident(_)) || tokens.get(j + 1)?.1 != Token::Punct(b'(') {
        return None;
    }
    let mut depth = 0usize;
    for (k, (_, t)) in tokens.iter().enumerate().skip(j + 1) {
        match t {
            Token::Punct(b'(') => depth += 1,
            Token::Punct(b')') => {
                depth -= 1;
                if depth == 0 {
                    return matches!(tokens.get(k + 1).map(|t| &t.1), Some(Token::Punct(b',' | b'>'))).then_some(k);
                }
            }
            Token::Punct(b'{' | b'}' | b';') | Token::Directive => return None,
            _ => {}
        }
    }
    None
}

/// a whole line that is an all-caps macro invocation without `;`, `NAME`
/// or `NAME(…)` with balanced parentheses closing the line (`QML_UNCREATABLE("…")`): the length of the name.
fn macro_invocation(word: &[u8]) -> Option<usize> {
    let n = word.iter().take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || **b == b'_').count();
    if n < 3 || !word[0].is_ascii_uppercase() {
        return None;
    }
    if n == word.len() {
        return Some(n);
    }
    if word[n] != b'(' || word.last() != Some(&b')') {
        return None;
    }
    let mut depth = 0i32;
    for (i, b) in word[n..].iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 && n + i + 1 != word.len() {
                    return None;
                }
            }
            b';' | b'{' | b'}' => return None,
            _ => {}
        }
    }
    (depth == 0).then_some(n)
}

/// The member-level forms of one class body `{ … }` (nested braces skipped), each with the end of its range.
/// an all-caps identifier alone on its line of a class body with errors, after a member, an
/// access label or another such line (`Q_OBJECT`, `QML_ELEMENT`, `Q_GADGET`): an object-like macro invocation without
/// `;`, which the grammar joins with the next member (`Q_OBJECT public:` loses every member after it).
fn bare_macro_lines(
    bytes: &[u8],
    (start, end): (usize, usize),
    has_error: &dyn Fn(usize, usize) -> bool,
    out: &mut Vec<(BlankedMacro, usize)>,
) {
    if bytes.get(start) != Some(&b'{') || end == 0 || end > bytes.len() {
        return;
    }
    let mut line_start = start + 1;
    while line_start < end - 1 {
        let line_end = bytes[line_start..end - 1].iter().position(|b| *b == b'\n').map_or(end - 1, |i| line_start + i);
        let line = &bytes[line_start..line_end];
        let lead = line.iter().take_while(|b| b.is_ascii_whitespace()).count();
        let word = line[lead..].trim_ascii_end();
        let macro_like = macro_invocation(word).is_some();
        if macro_like {
            let at = line_start + lead;
            // the last character before the line that is not in a comment line
            let mut stop = at;
            let before = loop {
                let previous = bytes[..stop].iter().rposition(|b| !b.is_ascii_whitespace());
                let Some(last) = previous else { break None };
                let from = bytes[..last].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                let line = bytes[from..=last].trim_ascii();
                if from > start && (line.starts_with(b"//") || line.starts_with(b"/*") || line.starts_with(b"*")) {
                    stop = from;
                    continue;
                }
                break Some(bytes[last]);
            };
            let after_member = matches!(before, Some(b'{' | b';' | b'}' | b':' | b')'))
                || before.is_some_and(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            // the next non-blank line
            let mut next_start = line_end.min(end - 1);
            let mut next_end;
            loop {
                next_end = bytes[next_start..end - 1].iter().skip(1).position(|b| *b == b'\n').map_or(end - 1, |i| next_start + 1 + i);
                if next_end >= end - 1 || !bytes[next_start..next_end].trim_ascii().is_empty() {
                    break;
                }
                next_start = next_end;
            }
            // the next line opens with an access label: the grammar reads `M public:` as one member
            let next = bytes[next_start..next_end].trim_ascii();
            let label = [&b"public"[..], b"private", b"protected", b"signals", b"slots", b"Q_SIGNALS", b"Q_SLOTS"]
                .iter()
                .any(|k| next.starts_with(k) && next[k.len()..].trim_ascii_start().first().is_some_and(|b| matches!(*b, b':' | b's')))
                // or another bare macro line (`Q_OBJECT` then `QML_ELEMENT`)
                || macro_invocation(next).is_some();
            if after_member && (label || has_error(at, next_end)) {
                let name_len = macro_invocation(word).unwrap_or(word.len());
                out.push((BlankedMacro { name: String::from_utf8_lossy(&word[..name_len]).into_owned(), kind: MacroKind::Specifier, start: at }, at + word.len()));
            }
        }
        line_start = line_end + 1;
    }
}

fn member_forms(
    bytes: &[u8],
    (start, end): (usize, usize),
    has_error: &dyn Fn(usize, usize) -> bool,
    out: &mut Vec<(BlankedMacro, usize)>,
) {
    if bytes.get(start) != Some(&b'{') || end == 0 || end > bytes.len() {
        return;
    }
    let mut scanner = Scanner { s: &bytes[..end - 1], i: start + 1 };
    let mut tokens: Vec<(usize, Token)> = Vec::new();
    while let Some(t) = scanner.next() {
        tokens.push(t);
    }
    let name = |w: &[u8]| String::from_utf8_lossy(w).into_owned();
    let mut depth = 0usize;
    let mut at_start = true;
    let mut i = 0;
    while i < tokens.len() {
        let (at, token) = (tokens[i].0, tokens[i].1.clone());
        if depth > 0 {
            match token {
                Token::Punct(b'{') => depth += 1,
                Token::Punct(b'}') => {
                    depth -= 1;
                    at_start = depth == 0;
                }
                _ => {}
            }
            i += 1;
            continue;
        }
        match token {
            Token::Directive => {
                i += 1;
                continue;
            }
            Token::Punct(b'{') => {
                depth = 1;
                at_start = false;
                i += 1;
                continue;
            }
            Token::Punct(b';' | b'}') => {
                at_start = true;
                i += 1;
                continue;
            }
            Token::Ident(b"public" | b"private" | b"protected")
                if tokens.get(i + 1).map(|t| &t.1) == Some(&Token::Punct(b':')) =>
            {
                at_start = true;
                i += 2;
                continue;
            }
            _ => {}
        }
        if !at_start {
            i += 1;
            continue;
        }
        // a template header of a member: `template <…>`
        if token == Token::Ident(b"template") && tokens.get(i + 1).map(|t| &t.1) == Some(&Token::Punct(b'<')) {
            let (mut angle, mut paren, mut j) = (1usize, 0usize, i + 2);
            let mut boundary = true;
            let mut candidates: Vec<(usize, usize, String)> = Vec::new();
            let mut closed = None;
            while j < tokens.len() {
                if angle == 1 && paren == 0 && boundary {
                    if let Some(k) = parameter_macro(&tokens, j) {
                        if let Token::Ident(w) = &tokens[j].1 {
                            candidates.push((tokens[j].0, token_end(tokens[k].0, &tokens[k].1), name(w)));
                        }
                        j = k + 1;
                        boundary = false;
                        continue;
                    }
                }
                match tokens[j].1 {
                    Token::Punct(b'{' | b'}' | b';') | Token::Directive => break,
                    Token::Punct(b'(' | b'[') => paren += 1,
                    Token::Punct(b')' | b']') => paren = paren.saturating_sub(1),
                    Token::Punct(b'<') if paren == 0 => angle += 1,
                    Token::Punct(b'>') if paren == 0 => {
                        angle -= 1;
                        if angle == 0 {
                            closed = Some(j);
                            break;
                        }
                    }
                    _ => {}
                }
                boundary = angle == 1 && paren == 0 && tokens[j].1 == Token::Punct(b',');
                j += 1;
            }
            let Some(close) = closed else {
                at_start = false;
                i += 1;
                continue;
            };
            if has_error(at, token_end(tokens[close].0, &tokens[close].1)) {
                for (s, e, n) in candidates {
                    out.push((BlankedMacro { name: n, kind: MacroKind::Parameter, start: s }, e));
                }
            }
            // the declaration after the header is still at its start
            i = close + 1;
            continue;
        }
        // a specifier run: identifiers and non-type specifiers ending with a type keyword
        let mut names: Vec<(usize, usize, String)> = Vec::new();
        let mut j = i;
        let mut ended = false;
        while j < tokens.len() {
            match &tokens[j].1 {
                Token::Ident(w) if TYPE_KEYWORDS.contains(w) => {
                    ended = true;
                    break;
                }
                Token::Ident(w) if NON_TYPE_SPECIFIERS.contains(w) => {}
                Token::Ident(w) if KEYWORDS.contains(w) => break,
                Token::Ident(w) => names.push((tokens[j].0, tokens[j].0 + w.len(), name(w))),
                _ => break,
            }
            j += 1;
        }
        if ended && !names.is_empty() {
            // the member declaration runs to the next `;`, `{` or `}`
            let member_end = tokens[j..]
                .iter()
                .find(|(_, t)| matches!(t, Token::Punct(b';' | b'{' | b'}')))
                .map_or(end - 1, |(at, _)| *at);
            if has_error(at, member_end) {
                for (s, e, n) in names {
                    out.push((BlankedMacro { name: n, kind: MacroKind::Specifier, start: s }, e));
                }
            }
        }
        at_start = false;
        i += 1;
    }
}

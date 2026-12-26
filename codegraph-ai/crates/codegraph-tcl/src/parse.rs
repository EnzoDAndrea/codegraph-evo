// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2024-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! Tcl scripts parsed as the Tcl 8.6
//! parser does (`Tcl_ParseCommand`, the dodekalogue): commands, words and the scripts nested
//! in them — command substitutions `[...]` (also in variable indexes and expressions), the
//! script arguments of the builtins in the declared table and the braced expressions of
//! `if`/`while`/`for`/`expr`. tree-sitter-tcl models Tcl commands as syntax and fails on
//! valid scripts (`$::env(X)`), so the crate parses Tcl itself.

/// How a nested script is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Top,
    /// `[...]`
    Subst,
    /// a script argument of a builtin
    Script,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKind {
    /// one text part (braced, quoted or bare without substitutions or backslashes)
    Simple,
    /// with substitutions or backslashes
    Word,
    /// `{*}word`
    Expand,
}

#[derive(Debug, Clone)]
pub struct Word {
    pub start: usize,
    pub end: usize,
    pub kind: WordKind,
    /// The text of a simple word without braces or quotes.
    pub literal: Option<String>,
    /// Scripts nested in this word: command substitutions, and the script itself when the
    /// word is a script argument of a builtin.
    pub nested: Vec<Script>,
}

#[derive(Debug, Clone)]
pub struct Command {
    pub start: usize,
    pub end: usize,
    pub words: Vec<Word>,
    pub via: Via,
    pub depth: usize,
    /// the braced arguments (word index) of a command that is not a Tcl builtin, read as
    /// scripts: code only if the procedure called runs them (`uplevel 1 $param`), which the resolver decides. Kept
    /// apart from `nested` (they are not code of the command by themselves).
    pub deferred: Vec<(usize, Script)>,
}

impl Command {
    pub fn name(&self) -> Option<&str> {
        self.words.first().and_then(|w| w.literal.as_deref())
    }
}

#[derive(Debug, Clone)]
pub struct Script {
    pub via: Via,
    /// For a script argument: the byte range of its content (inside the braces).
    pub start: usize,
    pub end: usize,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub offset: usize,
    pub message: &'static str,
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | 0x0b | 0x0c | b'\r')
}

/// Whether the byte at `k` is escaped by an odd run of backslashes before it.
fn escaped(text: &[u8], k: usize) -> bool {
    let mut n = 0;
    while n < k && text[k - 1 - n] == b'\\' {
        n += 1;
    }
    n % 2 == 1
}

/// the text of a word without substitutions is one token unless a `$` that starts no variable (a text token of
/// its own, TclParseVarName) stands beside other text.
fn one_text_token(text: &[u8]) -> bool {
    text == b"$" || !text.contains(&b'$')
}

fn is_list_space(c: u8) -> bool {
    is_space(c) || c == b'\n'
}

struct Parser<'s> {
    src: &'s [u8],
}

/// Parse a whole script.
pub fn parse(source: &[u8]) -> Result<Script, ParseError> {
    let p = Parser { src: source };
    let (commands, _) = p.script(0, source.len(), false, Via::Top, 0)?;
    Ok(Script { via: Via::Top, start: 0, end: source.len(), commands })
}

impl<'s> Parser<'s> {
    fn at(&self, i: usize, end: usize) -> Option<u8> {
        (i < end).then(|| self.src[i])
    }

    /// Whitespace between words: blanks and backslash-newline sequences.
    fn skip_space(&self, mut i: usize, end: usize) -> usize {
        loop {
            match self.at(i, end) {
                Some(c) if is_space(c) => i += 1,
                Some(b'\\') if self.at(i + 1, end) == Some(b'\n') => {
                    i += 2;
                }
                _ => return i,
            }
        }
    }

    /// The commands of a script; when `nested`, it ends at the `]` closing a substitution
    /// (returned position: that `]`).
    fn script(&self, start: usize, end: usize, nested: bool, via: Via, depth: usize) -> Result<(Vec<Command>, usize), ParseError> {
        let mut commands = Vec::new();
        let mut i = start;
        loop {
            // separators, blank lines and comments before a command
            loop {
                i = self.skip_space(i, end);
                match self.at(i, end) {
                    Some(b'\n') | Some(b';') => i += 1,
                    Some(b'#') => i = self.comment(i, end),
                    _ => break,
                }
            }
            match self.at(i, end) {
                None => return Ok((commands, i)),
                Some(b']') if nested => return Ok((commands, i)),
                _ => {}
            }
            let (command, next) = self.command(i, end, nested, via, depth)?;
            if let Some(c) = command {
                commands.push(c);
            }
            if next <= i {
                return Ok((commands, next));
            }
            i = next;
        }
    }

    /// A comment runs to an unescaped newline (a backslash-newline continues it).
    fn comment(&self, mut i: usize, end: usize) -> usize {
        while let Some(c) = self.at(i, end) {
            match c {
                b'\\' => i += 2,
                b'\n' => return i + 1,
                _ => i += 1,
            }
        }
        end
    }

    fn command(&self, start: usize, end: usize, nested: bool, via: Via, depth: usize) -> Result<(Option<Command>, usize), ParseError> {
        let mut words = Vec::new();
        let mut i = start;
        loop {
            i = self.skip_space(i, end);
            match self.at(i, end) {
                None => break,
                Some(b'\n') | Some(b';') => {
                    i += 1;
                    break;
                }
                Some(b']') if nested => break,
                _ => {}
            }
            let (word, next) = self.word(i, end, nested, depth)?;
            i = next;
            match self.expand_literal(&word) {
                // Tcl expands `{*}` of a literal list while parsing: one simple word per element
                Some(elements) => words.extend(elements),
                None => words.push(word),
            }
            // a word must be followed by a separator or the end of the command
            match self.at(i, end) {
                None => {}
                Some(c) if is_space(c) || c == b'\n' || c == b';' => {}
                Some(b'\\') if self.at(i + 1, end) == Some(b'\n') => {}
                Some(b']') if nested => {}
                Some(_) => {
                    let closer = self.src[i - 1];
                    return Err(ParseError {
                        offset: i,
                        message: if closer == b'}' { "extra characters after close-brace" } else { "extra characters after close-quote" },
                    });
                }
            }
        }
        if words.is_empty() {
            return Ok((None, i));
        }
        let mut command = Command { start, end: i, words, via, depth, deferred: Vec::new() };
        self.builtin(&mut command, depth)?;
        Ok((Some(command), i))
    }

    fn word(&self, start: usize, end: usize, nested: bool, depth: usize) -> Result<(Word, usize), ParseError> {
        // `{*}` followed by a non-blank starts an expanded word
        if self.src[start..end].starts_with(b"{*}") {
            if let Some(c) = self.at(start + 3, end) {
                if !is_space(c) && c != b'\n' && c != b';' && !(nested && c == b']') {
                    let (mut inner, next) = self.word(start + 3, end, nested, depth)?;
                    inner.start = start;
                    inner.kind = WordKind::Expand;
                    inner.literal = None;
                    return Ok((inner, next));
                }
            }
        }
        match self.src[start] {
            b'{' => {
                let close = self.braces(start, end)?;
                let inner = &self.src[start + 1..close];
                // a backslash-newline is the only substitution inside braces
                let continued = inner.windows(2).enumerate().any(|(k, w)| w == b"\\\n" && !escaped(inner, k));
                let (kind, literal) = if continued {
                    (WordKind::Word, None)
                } else {
                    (WordKind::Simple, Some(String::from_utf8_lossy(inner).into_owned()))
                };
                Ok((Word { start, end: close + 1, kind, literal, nested: Vec::new() }, close + 1))
            }
            b'"' => {
                let mut nested_scripts = Vec::new();
                let (close, plain) = self.tokens(start + 1, end, Stop::Quote, depth, &mut nested_scripts)?;
                let plain = plain && one_text_token(&self.src[start + 1..close]);
                let literal = plain.then(|| String::from_utf8_lossy(&self.src[start + 1..close]).into_owned());
                let kind = if plain { WordKind::Simple } else { WordKind::Word };
                Ok((Word { start, end: close + 1, kind, literal, nested: nested_scripts }, close + 1))
            }
            _ => {
                let mut nested_scripts = Vec::new();
                let stop = if nested { Stop::WordNested } else { Stop::Word };
                let (stop_at, plain) = self.tokens(start, end, stop, depth, &mut nested_scripts)?;
                let plain = plain && one_text_token(&self.src[start..stop_at]);
                let literal = plain.then(|| String::from_utf8_lossy(&self.src[start..stop_at]).into_owned());
                let kind = if plain { WordKind::Simple } else { WordKind::Word };
                Ok((Word { start, end: stop_at, kind, literal, nested: nested_scripts }, stop_at))
            }
        }
    }

    /// `{*}literal`: the list elements as simple words (None: not an expansion of a literal,
    /// or not a well-formed list).
    fn expand_literal(&self, word: &Word) -> Option<Vec<Word>> {
        if word.kind != WordKind::Expand {
            return None;
        }
        let inner_start = word.start + 3;
        let (content_start, content_end) = match self.src[inner_start] {
            b'{' | b'"' => (inner_start + 1, word.end - 1),
            _ => (inner_start, word.end),
        };
        // only a literal: no substitution in it
        let literal = {
            let mut probe = Vec::new();
            match self.src[inner_start] {
                b'{' => !self.src[content_start..content_end].windows(2).enumerate().any(|(k, w)| w == b"\\\n" && !escaped(&self.src[content_start..content_end], k)),
                b'"' => self.tokens(content_start, word.end, Stop::Quote, 0, &mut probe).map(|(_, plain)| plain).unwrap_or(false),
                _ => self.tokens(content_start, word.end, Stop::Word, 0, &mut probe).map(|(_, plain)| plain).unwrap_or(false),
            }
        };
        if !literal {
            return None;
        }
        let elements = self.list_elements(content_start, content_end).ok()?;
        // an element outside braces with a backslash is not a literal substring of the script (TclFindElement):
        // Tcl leaves the word expanded at run time
        if elements.iter().any(|&(s, e)| self.src[s] != b'{' && self.src[s..e].contains(&b'\\')) {
            return None;
        }
        Some(
            elements
                .into_iter()
                .map(|(s, e)| {
                    let text = match self.src[s] {
                        b'{' | b'"' if e - s >= 2 => &self.src[s + 1..e - 1],
                        _ => &self.src[s..e],
                    };
                    Word { start: s, end: e, kind: WordKind::Simple, literal: Some(String::from_utf8_lossy(text).into_owned()), nested: Vec::new() }
                })
                .collect(),
        )
    }

    /// The `}` matching the `{` at `start` (backslashes escape the next character).
    fn braces(&self, start: usize, end: usize) -> Result<usize, ParseError> {
        let mut level = 0usize;
        let mut i = start;
        while i < end {
            match self.src[i] {
                b'\\' => {
                    i += 2;
                    continue;
                }
                b'{' => level += 1,
                b'}' => {
                    level -= 1;
                    if level == 0 {
                        return Ok(i);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        Err(ParseError { offset: start, message: "missing close-brace" })
    }

    /// The text of a quoted word, a bare word or an array index up to its end; collects the
    /// command substitutions; `plain`: no substitution or backslash.
    fn tokens(&self, start: usize, end: usize, stop: Stop, depth: usize, out: &mut Vec<Script>) -> Result<(usize, bool), ParseError> {
        let mut i = start;
        let mut plain = true;
        loop {
            let Some(c) = self.at(i, end) else {
                return match stop {
                    Stop::Quote => Err(ParseError { offset: start - 1, message: "missing \"" }),
                    Stop::Paren => Ok((i, plain)),
                    _ => Ok((i, plain)),
                };
            };
            match (stop, c) {
                (Stop::Quote, b'"') => return Ok((i, plain)),
                (Stop::Paren, b')') => return Ok((i, plain)),
                (Stop::Word | Stop::WordNested, c) if is_space(c) || c == b'\n' || c == b';' => return Ok((i, plain)),
                (Stop::WordNested, b']') => return Ok((i, plain)),
                (_, b'\\') => {
                    if self.at(i + 1, end) == Some(b'\n') && matches!(stop, Stop::Word | Stop::WordNested) {
                        // a backslash-newline separates words
                        return Ok((i, plain));
                    }
                    plain = false;
                    i = self.backslash(i, end);
                }
                (_, b'[') => {
                    plain = false;
                    let (commands, close) = self.script(i + 1, end, true, Via::Subst, depth + 1)?;
                    if self.at(close, end) != Some(b']') {
                        return Err(ParseError { offset: i, message: "missing close-bracket" });
                    }
                    out.push(Script { via: Via::Subst, start: i + 1, end: close, commands });
                    i = close + 1;
                }
                (_, b'$') => {
                    let next = self.variable(i, end, depth, out)?;
                    if next > i + 1 {
                        plain = false;
                    }
                    i = next;
                }
                _ => i += 1,
            }
        }
    }

    /// The length of a backslash sequence (as Tcl_UtfBackslash), at least two bytes.
    fn backslash(&self, i: usize, end: usize) -> usize {
        let Some(c) = self.at(i + 1, end) else { return i + 1 };
        let hex = |from: usize, max: usize| {
            let mut j = from;
            while j < end && j - from < max && self.src[j].is_ascii_hexdigit() {
                j += 1;
            }
            j
        };
        match c {
            b'\n' => {
                // backslash-newline and the blanks after it
                let mut j = i + 2;
                while j < end && (self.src[j] == b' ' || self.src[j] == b'\t') {
                    j += 1;
                }
                j
            }
            b'x' => {
                let j = hex(i + 2, 2);
                if j > i + 2 { j } else { i + 2 }
            }
            b'u' => {
                let j = hex(i + 2, 4);
                if j > i + 2 { j } else { i + 2 }
            }
            b'U' => {
                let j = hex(i + 2, 8);
                if j > i + 2 { j } else { i + 2 }
            }
            b'0'..=b'7' => {
                let mut j = i + 1;
                while j < end && j - (i + 1) < 3 && (b'0'..=b'7').contains(&self.src[j]) {
                    j += 1;
                }
                j
            }
            _ => {
                // one UTF-8 character
                let mut j = i + 2;
                while j < end && (self.src[j] & 0xC0) == 0x80 {
                    j += 1;
                }
                j
            }
        }
    }

    /// A variable substitution at `$` (as TclParseVarName): `${name}`, a name of letters,
    /// digits, underscores and `::` separators, optionally followed by `(index)`; a lone `$`
    /// is text.
    fn variable(&self, start: usize, end: usize, depth: usize, out: &mut Vec<Script>) -> Result<usize, ParseError> {
        let mut i = start + 1;
        match self.at(i, end) {
            Some(b'{') => {
                while i < end && self.src[i] != b'}' {
                    i += 1;
                }
                if i >= end {
                    return Err(ParseError { offset: start, message: "missing close-brace for variable name" });
                }
                Ok(i + 1)
            }
            _ => {
                let name_start = i;
                loop {
                    match self.at(i, end) {
                        Some(c) if c.is_ascii_alphanumeric() || c == b'_' => i += 1,
                        Some(c) if c >= 0x80 => {
                            // Tcl 8.6 accepts Unicode word characters; a non-ASCII byte is
                            // part of one
                            i += 1;
                        }
                        Some(b':') if self.at(i + 1, end) == Some(b':') => {
                            i += 2;
                            while self.at(i, end) == Some(b':') {
                                i += 1;
                            }
                        }
                        _ => break,
                    }
                }
                if i == name_start {
                    return Ok(start + 1);
                }
                if self.at(i, end) == Some(b'(') {
                    let (close, _) = self.tokens(i + 1, end, Stop::Paren, depth, out)?;
                    if self.at(close, end) != Some(b')') {
                        return Err(ParseError { offset: i, message: "missing )" });
                    }
                    return Ok(close + 1);
                }
                Ok(i)
            }
        }
    }

    /// The command substitutions of an expression (`Tcl_ParseExpr`): braced operands are
    /// literal; quoted operands, variables and `[...]` substitute.
    fn expression(&self, start: usize, end: usize, depth: usize, out: &mut Vec<Script>) -> Result<(), ParseError> {
        let mut i = start;
        while i < end {
            match self.src[i] {
                b'{' => i = self.braces(i, end)? + 1,
                b'"' => {
                    let (close, _) = self.tokens(i + 1, end, Stop::Quote, depth, out)?;
                    i = close + 1;
                }
                b'[' => {
                    let (commands, close) = self.script(i + 1, end, true, Via::Subst, depth + 1)?;
                    if self.at(close, end) != Some(b']') {
                        return Err(ParseError { offset: i, message: "missing close-bracket" });
                    }
                    out.push(Script { via: Via::Subst, start: i + 1, end: close, commands });
                    i = close + 1;
                }
                b'$' => i = self.variable(i, end, depth, out)?.max(i + 1),
                b'\\' => i = self.backslash(i, end),
                _ => i += 1,
            }
        }
        Ok(())
    }

    /// The content of a braced word as a script of a builtin.
    fn script_word(&self, word: &mut Word, depth: usize) -> Result<(), ParseError> {
        if word.kind != WordKind::Expand && self.src[word.start] == b'{' {
            let (commands, _) = self.script(word.start + 1, word.end - 1, false, Via::Script, depth + 1)?;
            word.nested.push(Script { via: Via::Script, start: word.start + 1, end: word.end - 1, commands });
        }
        Ok(())
    }

    fn expr_word(&self, word: &mut Word, depth: usize) -> Result<(), ParseError> {
        if word.kind != WordKind::Expand && self.src[word.start] == b'{' {
            let mut out = Vec::new();
            self.expression(word.start + 1, word.end - 1, depth + 1, &mut out)?;
            word.nested.extend(out);
        }
        Ok(())
    }

    /// Elements of a braced list with their byte ranges.
    fn list_elements(&self, start: usize, end: usize) -> Result<Vec<(usize, usize)>, ParseError> {
        let mut out = Vec::new();
        let mut i = start;
        loop {
            while i < end && is_list_space(self.src[i]) {
                i += 1;
            }
            if i >= end {
                return Ok(out);
            }
            let element_end = match self.src[i] {
                b'{' => self.braces(i, end)? + 1,
                b'"' => {
                    let mut j = i + 1;
                    while j < end && self.src[j] != b'"' {
                        if self.src[j] == b'\\' {
                            j += 1;
                        }
                        j += 1;
                    }
                    (j + 1).min(end)
                }
                _ => {
                    let mut j = i;
                    while j < end && !is_list_space(self.src[j]) {
                        if self.src[j] == b'\\' {
                            j += 1;
                        }
                        j += 1;
                    }
                    j.min(end)
                }
            };
            out.push((i, element_end));
            i = element_end;
        }
    }

    /// The script and expression arguments of the builtins (the oracle's table).
    fn builtin(&self, command: &mut Command, depth: usize) -> Result<(), ParseError> {
        let Some(name) = command.name() else { return Ok(()) };
        let name = name.strip_prefix("::").unwrap_or(name).to_owned();
        let n = command.words.len();
        let is = |w: &Word, s: &str| w.literal.as_deref() == Some(s);
        let words = &mut command.words;
        match name.as_str() {
            "proc" if n == 4 => self.script_word(&mut words[3], depth)?,
            "if" => {
                let mut i = 1;
                while i < n {
                    self.expr_word(&mut words[i], depth)?;
                    i += 1;
                    if i < n && is(&words[i], "then") {
                        i += 1;
                    }
                    if i < n {
                        self.script_word(&mut words[i], depth)?;
                    }
                    i += 1;
                    if i < n && is(&words[i], "elseif") {
                        i += 1;
                        continue;
                    }
                    if i < n && is(&words[i], "else") {
                        i += 1;
                    }
                    if i < n {
                        self.script_word(&mut words[i], depth)?;
                    }
                    break;
                }
            }
            "while" if n == 3 => {
                self.expr_word(&mut words[1], depth)?;
                self.script_word(&mut words[2], depth)?;
            }
            "for" if n == 5 => {
                self.script_word(&mut words[1], depth)?;
                self.expr_word(&mut words[2], depth)?;
                self.script_word(&mut words[3], depth)?;
                self.script_word(&mut words[4], depth)?;
            }
            "foreach" | "lmap" if n >= 4 && n % 2 == 0 => self.script_word(&mut words[n - 1], depth)?,
            "catch" if (2..=4).contains(&n) => self.script_word(&mut words[1], depth)?,
            "time" if n == 2 || n == 3 => self.script_word(&mut words[1], depth)?,
            "expr" if n == 2 => self.expr_word(&mut words[1], depth)?,
            "try" if n >= 2 => {
                self.script_word(&mut words[1], depth)?;
                let mut i = 2;
                while i < n {
                    if (is(&words[i], "on") || is(&words[i], "trap")) && i + 3 < n {
                        self.script_word(&mut words[i + 3], depth)?;
                        i += 4;
                    } else if is(&words[i], "finally") && i + 1 < n {
                        self.script_word(&mut words[i + 1], depth)?;
                        i += 2;
                    } else {
                        break;
                    }
                }
            }
            "namespace" if n == 4 && is(&words[1], "eval") => self.script_word(&mut words[3], depth)?,
            "dict" if n >= 3 && (is(&words[1], "for") || is(&words[1], "map") || is(&words[1], "with") || is(&words[1], "update")) => {
                self.script_word(&mut words[n - 1], depth)?
            }
            "switch" if n >= 3 => {
                let mut i = 1;
                while i < n {
                    let Some(t) = words[i].literal.as_deref() else { break };
                    if !t.starts_with('-') {
                        break;
                    }
                    if t == "--" {
                        i += 1;
                        break;
                    }
                    if t == "-matchvar" || t == "-indexvar" {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1; // the string
                if n.checked_sub(i) == Some(1) {
                    let w = &words[i];
                    if w.kind != WordKind::Expand && self.src[w.start] == b'{' {
                        let elements = self.list_elements(w.start + 1, w.end - 1)?;
                        let mut scripts = Vec::new();
                        for (k, &(s, e)) in elements.iter().enumerate() {
                            if k % 2 == 1 && !(e - s == 1 && self.src[s] == b'-') && self.src[s] == b'{' {
                                let (commands, _) = self.script(s + 1, e - 1, false, Via::Script, depth + 1)?;
                                scripts.push(Script { via: Via::Script, start: s + 1, end: e - 1, commands });
                            }
                        }
                        words[i].nested.extend(scripts);
                    }
                } else {
                    let mut k = i + 1;
                    while k < n {
                        if !is(&words[k], "-") {
                            self.script_word(&mut words[k], depth)?;
                        }
                        k += 2;
                    }
                }
            }
            // a braced argument that does not read as a script is no code
            _ if !crate::model::BUILTINS.contains(&name.as_str()) => {
                for (k, w) in words.iter().enumerate().skip(1) {
                    if w.kind != WordKind::Expand && self.src[w.start] == b'{' && w.end > w.start + 1 {
                        if let Ok((commands, _)) = self.script(w.start + 1, w.end - 1, false, Via::Script, depth + 1) {
                            command.deferred.push((k, Script { via: Via::Script, start: w.start + 1, end: w.end - 1, commands }));
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Stop {
    /// a quoted word: the closing `"`
    Quote,
    /// a bare word
    Word,
    /// a bare word inside `[...]`
    WordNested,
    /// an array index: `)`
    Paren,
}

/// Every command of a script, depth first, with the nesting it is reached through.
pub fn walk<'a>(script: &'a Script, out: &mut Vec<&'a Command>) {
    for c in &script.commands {
        out.push(c);
        for w in &c.words {
            for s in &w.nested {
                walk(s, out);
            }
        }
    }
}

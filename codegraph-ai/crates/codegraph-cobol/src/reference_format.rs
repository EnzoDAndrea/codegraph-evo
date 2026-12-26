// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// tokens of a COBOL
// source in fixed reference format, as the compiler sees them.
// free source format too (`cobc -free`).

/// Tab stops of 8 columns (GnuCOBOL default `-ftab-width=8`).
const TAB_WIDTH: usize = 8;
/// Area A starts at column 8, the program text ends at column 72.
const TEXT_START: usize = 7;
const TEXT_END: usize = 72;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// COBOL word or integer (paragraph names may be all digits).
    Word,
    /// Alphanumeric/national literal; `text` holds the value without quotes.
    Literal,
    /// Separator period (followed by a space or the end of the line).
    Period,
    /// Any other character sequence (operators, parentheses, pseudo-text `==`).
    Other,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: Kind,
    pub text: String,
    /// Upper-cased `text` for keyword comparisons.
    pub upper: String,
    /// 1-based line of the first character.
    pub line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
}

/// One physical line expanded for column positions: (expanded char, source byte).
struct Columns {
    chars: Vec<(char, usize)>,
}

impl Columns {
    fn new(line: &str, line_start: usize) -> Self {
        let mut chars = Vec::new();
        for (offset, c) in line.char_indices() {
            if c == '\t' {
                let pad = TAB_WIDTH - chars.len() % TAB_WIDTH;
                chars.extend(std::iter::repeat_n((' ', line_start + offset), pad));
            } else {
                chars.push((c, line_start + offset));
            }
        }
        Self { chars }
    }

    fn indicator(&self) -> char {
        self.chars.get(TEXT_START - 1).map_or(' ', |(c, _)| *c)
    }

    /// in free format the whole line is program text.
    fn all(&self) -> &[(char, usize)] {
        &self.chars
    }

    /// Program text: columns 8..=72.
    fn text(&self) -> &[(char, usize)] {
        let end = self.chars.len().min(TEXT_END);
        if end <= TEXT_START {
            &[]
        } else {
            &self.chars[TEXT_START..end]
        }
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '$' | '#' | '@')
}

/// the format a source directive selects (`>>SOURCE [FORMAT] [IS] FREE|FIXED`,
/// `$SET SOURCEFORMAT"FREE"`), if the line is one.
fn format_directive(line: &str) -> Option<bool> {
    let upper = line.trim_start().to_uppercase();
    let rest = if let Some(rest) = upper.strip_prefix(">>") {
        let rest = rest.trim_start().strip_prefix("SOURCE")?;
        let rest = rest.trim_start();
        let rest = rest.strip_prefix("FORMAT").unwrap_or(rest).trim_start();
        rest.strip_prefix("IS").unwrap_or(rest).trim_start().to_owned()
    } else if upper.starts_with("$SET") && upper.contains("SOURCEFORMAT") {
        upper.split("SOURCEFORMAT").nth(1)?.trim_start_matches([' ', '(', '"', '\'']).to_owned()
    } else {
        return None;
    };
    if rest.starts_with("FREE") {
        Some(true)
    } else if rest.starts_with("FIXED") {
        Some(false)
    } else {
        None
    }
}

/// without a directive a source is in free format when a line has, in column 7, a
/// character that is not a fixed-format indicator, or starts `*>`/`>>` before column 8
/// (GnuCOBOL rejects both in fixed format: "invalid indicator").
fn free_format(source: &str) -> bool {
    source.split('\n').any(|raw| {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if raw.trim().is_empty() {
            return false;
        }
        let columns = Columns::new(raw, 0);
        let chars: Vec<char> = columns.chars.iter().map(|(c, _)| *c).collect();
        let first = chars.iter().position(|c| *c != ' ').unwrap_or(0);
        let lead: String = chars[first..].iter().take(2).collect();
        if first < TEXT_START && (lead == "*>" || lead == ">>") {
            return true;
        }
        chars.get(TEXT_START - 1).is_some_and(|c| !matches!(c, ' ' | '*' | '/' | '-' | 'D' | 'd' | '$'))
    })
}

/// Tokenize `source`. Comment lines (`*`, `/`), debugging lines (`D`) and
/// compiler-directive lines (`>>…`) produce no tokens; `*>` starts an inline comment;
/// a literal left open at column 72 continues on the next `-` continuation line.
/// free format (detected, or selected by a source-format directive): the whole line
/// is program text, a line starting `*>` is a comment.
pub fn tokenize(source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut offset = 0;
    // Open literal across a continuation: (token index, quote).
    let mut open: Option<(usize, char)> = None;
    let mut free = free_format(source);
    for (index, raw) in source.split('\n').enumerate() {
        let line_start = offset;
        offset += raw.len() + 1;
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let columns = Columns::new(raw, line_start);
        if let Some(selected) = format_directive(if free { raw } else { raw.get(TEXT_START.min(raw.len())..).unwrap_or("") })
            .or_else(|| format_directive(raw))
        {
            free = selected;
            continue;
        }
        let indicator = if free { ' ' } else { columns.indicator() };
        if matches!(indicator, '*' | '/' | 'D' | 'd') {
            continue;
        }
        let text = if free { columns.all() } else { columns.text() };
        let trimmed: String = text.iter().map(|(c, _)| *c).collect::<String>().trim_start().to_owned();
        if trimmed.starts_with(">>") || (free && trimmed.starts_with("*>")) {
            continue;
        }
        let line = index + 1;
        let mut i = 0;
        if indicator == '-' {
            // Continuation: blanks, then the quote that resumes the open literal.
            while i < text.len() && text[i].0 == ' ' {
                i += 1;
            }
            if let Some((token, quote)) = open {
                if i < text.len() && text[i].0 == quote {
                    i += 1;
                    let (value, closed, end) = scan_literal(text, i, quote);
                    let literal = &mut tokens[token];
                    let literal: &mut Token = literal;
                    literal.text.push_str(&value);
                    literal.upper = literal.text.to_uppercase();
                    literal.end_byte = end;
                    i = closed.unwrap_or(text.len());
                    open = if closed.is_some() { None } else { Some((token, quote)) };
                }
            }
        } else {
            open = None;
        }
        while i < text.len() {
            let (c, byte) = text[i];
            if c == ' ' || c == ',' || c == ';' {
                i += 1;
                continue;
            }
            if c == '*' && text.get(i + 1).is_some_and(|(n, _)| *n == '>') {
                break;
            }
            if c == '\'' || c == '"' {
                let (value, closed, end) = scan_literal(text, i + 1, c);
                tokens.push(Token { kind: Kind::Literal, upper: value.to_uppercase(), text: value, line, start_byte: byte, end_byte: end });
                match closed {
                    Some(next) => i = next,
                    None => {
                        open = Some((tokens.len() - 1, c));
                        i = text.len();
                    }
                }
                continue;
            }
            if c == '.' && text.get(i + 1).is_none_or(|(n, _)| *n == ' ') {
                tokens.push(Token { kind: Kind::Period, text: ".".into(), upper: ".".into(), line, start_byte: byte, end_byte: byte + 1 });
                i += 1;
                continue;
            }
            if is_word_char(c) {
                let start = i;
                // Words and numeric literals; a decimal point or comma inside a number
                // (`1.5`, `9(5).99`) is not a separator.
                while i < text.len() {
                    let (d, _) = text[i];
                    let embedded_point = matches!(d, '.' | ',')
                        && text.get(i + 1).is_some_and(|(n, _)| n.is_ascii_digit())
                        && i > start;
                    if is_word_char(d) || embedded_point {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let word: String = text[start..i].iter().map(|(c, _)| *c).collect();
                let end = text[i - 1].1 + text[i - 1].0.len_utf8();
                tokens.push(Token { kind: Kind::Word, upper: word.to_uppercase(), text: word, line, start_byte: byte, end_byte: end });
                continue;
            }
            // Pseudo-text delimiter or single character.
            let len = if c == '=' && text.get(i + 1).is_some_and(|(n, _)| *n == '=') { 2 } else { 1 };
            let other: String = text[i..i + len].iter().map(|(c, _)| *c).collect();
            tokens.push(Token { kind: Kind::Other, upper: other.clone(), text: other, line, start_byte: byte, end_byte: byte + len });
            i += len;
        }
    }
    tokens
}

/// Literal body from `start` to the closing `quote` (doubled quotes are one quote).
/// Returns (value, index after the closing quote, end byte).
fn scan_literal(text: &[(char, usize)], start: usize, quote: char) -> (String, Option<usize>, usize) {
    let mut value = String::new();
    let mut i = start;
    while i < text.len() {
        let (c, byte) = text[i];
        if c == quote {
            if text.get(i + 1).is_some_and(|(n, _)| *n == quote) {
                value.push(quote);
                i += 2;
                continue;
            }
            return (value, Some(i + 1), byte + 1);
        }
        value.push(c);
        i += 1;
    }
    let end = text.last().map_or(0, |(c, b)| b + c.len_utf8());
    (value, None, end)
}

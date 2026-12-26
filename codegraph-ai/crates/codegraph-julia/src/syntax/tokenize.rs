// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// port of the JuliaSyntax
// tokenizer (JuliaSyntax/src/julia/tokenize.jl). Byte positions are 0-based offsets in
// the source; a token covers `start..end` (end exclusive). Character classes come from
// the oracle runtime (unicode_tables.rs).

use super::kinds::*;
use super::unicode_tables as tables;

/// End of input, outside the Unicode range (Julia's `typemax(Char)`).
const EOF_CHAR: u32 = u32::MAX;

fn in_ranges(table: &[(u32, u32)], c: u32) -> bool {
    table.binary_search_by(|&(a, b)| if c < a { std::cmp::Ordering::Greater } else if c > b { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal }).is_ok()
}

pub fn is_identifier_char(c: u32) -> bool {
    c != EOF_CHAR && in_ranges(tables::ID_CHAR, c)
}

pub fn is_identifier_start_char(c: u32) -> bool {
    c != EOF_CHAR && in_ranges(tables::ID_START, c)
}

fn is_invisible_char(c: u32) -> bool {
    in_ranges(tables::INVISIBLE, c)
}

fn is_never_id_char(c: u32) -> bool {
    in_ranges(tables::NEVER_ID, c)
}

fn unicode_op(c: u32) -> Option<u8> {
    tables::UNICODE_OPS.binary_search_by_key(&c, |&(code, _)| code).ok().map(|i| tables::UNICODE_OPS[i].1)
}

fn is_operator_start_char(c: u32) -> bool {
    if c == EOF_CHAR {
        return false;
    }
    let ch = char::from_u32(c).unwrap_or('\0');
    "!#$%&*+-−/:<=>?@\\^|~÷⊻'".contains(ch) || "∈≔⩴≕¬√∛∜".contains(ch) || unicode_op(c).is_some()
}

fn is_dottable_operator_start_char(c: u32) -> bool {
    !matches!(char::from_u32(c), Some('?' | '$' | ':' | '\'' | '#' | '@')) && is_operator_start_char(c)
}

fn isopsuffix(c: u32) -> bool {
    c != EOF_CHAR && in_ranges(tables::OPSUFFIX, c)
}

fn optakessuffix(k: K) -> bool {
    k.is_operator()
        && !(k.is_prec_assignment()
            || matches!(k, Question | Subtype | Supertype | AndAnd | OrOr | In | Isa | Colon | Dollar | DoubleColon | Where | Dot | Not | DotPrime | Arrow)
            || (NotU..=Fourthroot).contains(&k))
}

fn is_digit(c: u32) -> bool {
    (b'0' as u32..=b'9' as u32).contains(&c)
}

fn is_hex(c: u32) -> bool {
    is_digit(c) || (b'a' as u32..=b'f' as u32).contains(&c) || (b'A' as u32..=b'F' as u32).contains(&c)
}

fn is_binary(c: u32) -> bool {
    c == b'0' as u32 || c == b'1' as u32
}

fn is_octal(c: u32) -> bool {
    (b'0' as u32..=b'7' as u32).contains(&c)
}

fn is_whitespace_char(c: u32) -> bool {
    c != EOF_CHAR && in_ranges(tables::WHITESPACE, c)
}

/// No grapheme break between a letter and `c` (Extend, SpacingMark, ZWJ).
fn grapheme_extends(c: u32) -> bool {
    c != EOF_CHAR && in_ranges(tables::GEXTEND, c)
}

fn ch(c: char) -> u32 {
    c as u32
}

#[derive(Debug, Clone, Copy)]
pub struct RawToken {
    pub kind: K,
    pub start: usize,
    pub end: usize,
    pub prec: u8,
}

#[derive(Debug, Clone, Copy)]
struct StringState {
    triplestr: bool,
    raw: bool,
    delim: u32,
    paren_depth: i32,
}

pub struct Lexer<'a> {
    src: &'a [u8],
    io_pos: usize,
    token_start: usize,
    last_token: K,
    string_states: Vec<StringState>,
    chars: [u32; 4],
    charspos: [usize; 4],
}

const KEYWORDS: &[(&str, K)] = &[
    ("baremodule", Baremodule),
    ("begin", Begin),
    ("break", Break),
    ("catch", Catch),
    ("const", Const),
    ("continue", Continue),
    ("do", Do),
    ("else", Else),
    ("elseif", Elseif),
    ("end", End),
    ("export", Export),
    ("finally", Finally),
    ("for", For),
    ("function", Function),
    ("global", Global),
    ("if", If),
    ("import", Import),
    ("let", Let),
    ("local", Local),
    ("macro", Macro),
    ("module", Module),
    ("public", Public),
    ("quote", Quote),
    ("return", Return),
    ("struct", Struct),
    ("try", Try),
    ("typegroup", Typegroup),
    ("using", Using),
    ("while", While),
    ("in", In),
    ("isa", Isa),
    ("where", Where),
    ("abstract", Abstract),
    ("as", As),
    ("doc", Doc),
    ("mutable", Mutable),
    ("outer", Outer),
    ("primitive", Primitive),
    ("type", Type),
    ("var", Var),
    ("VERSION", VERSION),
];

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str, start: usize) -> Self {
        let mut l = Lexer {
            src: src.as_bytes(),
            io_pos: start,
            token_start: start,
            last_token: Error,
            string_states: Vec::new(),
            chars: [ch(' '), EOF_CHAR, EOF_CHAR, EOF_CHAR],
            charspos: [start; 4],
        };
        // Lexer(io): c1 = ' ' at the start position, then up to three characters.
        let p1 = l.io_pos;
        let (c2, p2) = l.read_io();
        let (c3, p3) = l.read_io();
        let (c4, p4) = l.read_io();
        l.chars = [ch(' '), c2, c3, c4];
        l.charspos = [p1, p2, p3, p4];
        l.token_start = l.charspos[0];
        l
    }

    fn read_io(&mut self) -> (u32, usize) {
        if self.io_pos >= self.src.len() {
            return (EOF_CHAR, self.io_pos);
        }
        let b = self.src[self.io_pos];
        let len = if b < 0x80 {
            1
        } else if b >= 0xf0 {
            4
        } else if b >= 0xe0 {
            3
        } else {
            2
        };
        let end = (self.io_pos + len).min(self.src.len());
        let c = std::str::from_utf8(&self.src[self.io_pos..end]).ok().and_then(|s| s.chars().next()).map_or(0xfffd, |c| c as u32);
        self.io_pos = end;
        (c, self.io_pos)
    }

    fn peekchar(&self) -> u32 {
        self.chars[1]
    }

    fn dpeekchar(&self) -> (u32, u32) {
        (self.chars[1], self.chars[2])
    }

    fn peekchar3(&self) -> (u32, u32, u32) {
        (self.chars[1], self.chars[2], self.chars[3])
    }

    fn position(&self) -> usize {
        self.charspos[0]
    }

    fn readchar(&mut self) -> u32 {
        let (c, p) = self.read_io();
        self.chars = [self.chars[1], self.chars[2], self.chars[3], c];
        self.charspos = [self.charspos[1], self.charspos[2], self.charspos[3], p];
        self.chars[0]
    }

    fn accept(&mut self, f: impl Fn(u32) -> bool) -> bool {
        let ok = f(self.peekchar());
        if ok {
            self.readchar();
        }
        ok
    }

    fn accept_char(&mut self, c: char) -> bool {
        self.accept(|p| p == ch(c))
    }

    fn accept_any(&mut self, set: &str) -> bool {
        self.accept(|p| char::from_u32(p).is_some_and(|c| set.contains(c)))
    }

    fn accept_batch(&mut self, f: impl Fn(u32) -> bool) -> bool {
        let mut ok = false;
        while self.accept(&f) {
            ok = true;
        }
        ok
    }

    fn emit(&mut self, kind: K) -> RawToken {
        let t = RawToken { kind, start: self.token_start, end: self.position(), prec: prec::NONE };
        self.last_token = kind;
        t
    }

    fn emit_operator(&mut self, mut kind: K, precedence: u8, take_suffix: bool) -> RawToken {
        if take_suffix {
            while isopsuffix(self.peekchar()) {
                self.readchar();
                kind = Operator;
            }
        }
        let t = RawToken { kind, start: self.token_start, end: self.position(), prec: precedence };
        self.last_token = kind;
        t
    }

    fn emit_op(&mut self, kind: K, precedence: u8) -> RawToken {
        self.emit_operator(kind, precedence, optakessuffix(kind))
    }

    fn compound_assign_follows(&self) -> bool {
        let (pc, ppc) = self.dpeekchar();
        pc == ch('=') && ppc != ch('=') && ppc != ch('>')
    }

    fn emit_operator_or_compound_assign(&mut self, kind: K, p: u8) -> RawToken {
        if self.compound_assign_follows() {
            return self.emit_op(Operator, prec::COMPOUND_ASSIGN);
        }
        self.emit_op(kind, p)
    }

    fn emit_wrapping_operator_or_compound_assign(&mut self, kind: K, p: u8) -> RawToken {
        if self.compound_assign_follows() {
            return self.emit_op(kind, prec::COMPOUND_ASSIGN);
        }
        self.emit_op(kind, p)
    }

    pub fn next_token(&mut self) -> RawToken {
        self.token_start = self.charspos[0];
        if !self.string_states.is_empty() {
            self.lex_string_chunk()
        } else {
            let c = self.readchar();
            self.next_token_char(c)
        }
    }

    fn next_token_char(&mut self, c: u32) -> RawToken {
        let Some(cc) = char::from_u32(c) else { return self.emit(EndMarker) };
        match cc {
            _ if c == EOF_CHAR => self.emit(EndMarker),
            _ if is_whitespace_char(c) => self.lex_whitespace(c),
            '[' => self.emit(LBracket),
            ']' => self.emit(RBracket),
            '{' => self.emit(LBrace),
            ';' => self.emit(Semicolon),
            '}' => self.emit(RBrace),
            '(' => self.emit(LParen),
            ')' => self.emit(RParen),
            ',' => self.emit(Comma),
            '*' => self.lex_star(),
            '^' => self.emit_operator_or_compound_assign(Operator, prec::POWER),
            '@' => self.emit(At),
            '?' => self.emit(Question),
            '$' => self.emit_operator_or_compound_assign(Dollar, prec::PLUS),
            '⊻' => self.emit_operator_or_compound_assign(Operator, prec::PLUS),
            '~' => self.emit(Tilde),
            '#' => self.lex_comment(),
            '=' => self.lex_equal(),
            '!' => self.lex_exclaim(),
            '>' => self.lex_greater(),
            '<' => self.lex_less(),
            ':' => self.lex_colon(),
            '|' => self.lex_bar(),
            '&' => self.lex_amper(),
            '\'' => self.lex_prime(),
            '÷' => self.emit_operator_or_compound_assign(Operator, prec::TIMES),
            '"' => self.lex_quote(),
            '%' => self.emit_operator_or_compound_assign(Operator, prec::TIMES),
            '/' => {
                let p = if self.accept_char('/') { prec::RATIONAL } else { prec::TIMES };
                self.emit_operator_or_compound_assign(Operator, p)
            }
            '\\' => self.emit_operator_or_compound_assign(Operator, prec::TIMES),
            '.' => self.lex_dot(),
            '+' => self.lex_plus(),
            '-' => self.lex_minus(),
            '`' => self.lex_backtick(),
            '−' => self.emit_operator_or_compound_assign(Minus, prec::PLUS),
            '∈' => self.emit_op(ElementOf, prec::COMPARISON),
            '⋆' => self.emit_op(StarOp, prec::TIMES),
            '±' => self.emit_op(PlusMinus, prec::PLUS),
            '∓' => self.emit_op(MinusPlus, prec::PLUS),
            '¬' => self.emit(NotU),
            '√' => self.emit(Sqrt),
            '∛' => self.emit(Cbrt),
            '∜' => self.emit(Fourthroot),
            '≔' => self.emit_op(ColonEqU, prec::ASSIGNMENT),
            '⩴' => self.emit_op(EqEqColonU, prec::ASSIGNMENT),
            '≕' => self.emit_op(EqColonU, prec::ASSIGNMENT),
            _ => {
                if let Some(p) = unicode_op(c) {
                    self.emit_op(Operator, p)
                } else if is_identifier_start_char(c) {
                    self.lex_identifier(c)
                } else if is_digit(c) {
                    self.lex_digit(Integer)
                } else if c == 0xfffd && false {
                    self.emit(ErrorInvalidUTF8)
                } else if is_invisible_char(c) {
                    self.emit(ErrorInvisibleChar)
                } else if is_identifier_char(c) {
                    self.emit(ErrorIdentifierStart)
                } else {
                    self.emit(ErrorUnknownCharacter)
                }
            }
        }
    }

    fn lex_string_chunk(&mut self) -> RawToken {
        let state = *self.string_states.last().unwrap();
        if state.paren_depth > 0 {
            let c = self.readchar();
            if c == ch('(') {
                self.string_states.last_mut().unwrap().paren_depth += 1;
                return self.emit(LParen);
            } else if c == ch(')') {
                self.string_states.last_mut().unwrap().paren_depth -= 1;
                return self.emit(RParen);
            } else {
                return self.next_token_char(c);
            }
        }
        let mut pc = self.peekchar();
        if self.last_token == Dollar {
            pc = self.peekchar();
            if pc == ch('(') {
                self.readchar();
                self.string_states.last_mut().unwrap().paren_depth += 1;
                return self.emit(LParen);
            } else if is_identifier_start_char(pc) {
                let c = self.readchar();
                return self.lex_identifier(c);
            }
        } else if self.last_token == Identifier && !(pc == EOF_CHAR || is_operator_start_char(pc) || is_never_id_char(pc)) {
            self.readchar();
            return self.emit(ErrorInvalidInterpolationTerminator);
        }
        if pc == EOF_CHAR {
            return self.emit(EndMarker);
        } else if !state.raw && pc == ch('$') {
            self.readchar();
            return self.emit(Dollar);
        } else if !state.raw && pc == ch('\\') && {
            let pc2 = self.dpeekchar().1;
            pc2 == ch('\r') || pc2 == ch('\n')
        } {
            let pc2 = self.dpeekchar().1;
            self.readchar();
            self.readchar();
            if pc2 == ch('\r') && self.peekchar() == ch('\n') {
                self.readchar();
            }
            while {
                let p = self.peekchar();
                p == ch(' ') || p == ch('\t')
            } {
                self.readchar();
            }
            return self.emit(Whitespace);
        } else if pc == state.delim && self.string_terminates(state.delim, state.triplestr) {
            if state.delim == ch('\'') && self.last_token == Prime && self.dpeekchar().1 == ch('\'') {
                self.readchar();
                return self.emit(Char);
            }
            self.string_states.pop();
            self.readchar();
            if state.triplestr {
                self.readchar();
                self.readchar();
                return self.emit(if state.delim == ch('"') { TripleDQuote } else { TripleBacktick });
            } else {
                return self.emit(if state.delim == ch('"') {
                    DQuote
                } else if state.delim == ch('`') {
                    Backtick
                } else {
                    Prime
                });
            }
        }
        // Read a chunk of string characters (bidi tracking only matters for errors).
        let mut bidi = (0i32, 0i32);
        if state.raw {
            loop {
                let pc = self.peekchar();
                if self.string_terminates(state.delim, state.triplestr) || pc == EOF_CHAR {
                    break;
                } else if state.triplestr && (pc == ch('\n') || pc == ch('\r')) {
                    self.readchar();
                    if pc == ch('\n') {
                        bidi = (0, 0);
                    } else if pc == ch('\r') && self.peekchar() == ch('\n') {
                        bidi = (0, 0);
                        self.readchar();
                    }
                    break;
                }
                let c = self.readchar();
                if c == ch('\\') {
                    let mut n = 1;
                    while self.peekchar() == ch('\\') {
                        self.readchar();
                        n += 1;
                    }
                    if self.peekchar() == state.delim && n % 2 == 1 {
                        self.readchar();
                    }
                }
                bidi = update_bidi(bidi, c);
            }
        } else {
            loop {
                let pc = self.peekchar();
                if pc == ch('$') || pc == EOF_CHAR {
                    break;
                } else if state.triplestr && (pc == ch('\n') || pc == ch('\r')) {
                    self.readchar();
                    if pc == ch('\n') {
                        bidi = (0, 0);
                    } else if pc == ch('\r') && self.peekchar() == ch('\n') {
                        self.readchar();
                        bidi = (0, 0);
                    }
                    break;
                } else if pc == state.delim && self.string_terminates(state.delim, state.triplestr) {
                    break;
                } else if pc == ch('\\') {
                    let (_, pc2, pc3) = self.peekchar3();
                    if pc2 == ch('\r') || pc2 == ch('\n') {
                        if pc2 == ch('\n') || pc3 == ch('\n') {
                            bidi = (0, 0);
                        }
                        break;
                    }
                }
                let mut c = self.readchar();
                if c == ch('\\') {
                    c = self.readchar();
                    if c == EOF_CHAR {
                        break;
                    }
                }
                bidi = update_bidi(bidi, c);
            }
        }
        let outk = if state.delim == ch('\'') {
            Char
        } else if bidi != (0, 0) {
            ErrorBidiFormatting
        } else if state.delim == ch('"') {
            String
        } else {
            CmdString
        };
        self.emit(outk)
    }

    fn lex_whitespace(&mut self, mut c: u32) -> RawToken {
        let mut k = Whitespace;
        loop {
            if c == ch('\n') {
                k = NewlineWs;
            }
            let (pc, ppc) = self.dpeekchar();
            if !is_whitespace_char(pc) || (k == NewlineWs && (pc == ch('\n') || (pc == ch('\r') && ppc == ch('\n')))) {
                break;
            }
            c = self.readchar();
        }
        self.emit(k)
    }

    fn lex_comment(&mut self) -> RawToken {
        if self.peekchar() != ch('=') {
            loop {
                let (pc, ppc) = self.dpeekchar();
                if pc == ch('\n') || (pc == ch('\r') && ppc == ch('\n')) || pc == EOF_CHAR {
                    return self.emit(Comment);
                }
                self.readchar();
            }
        } else {
            let mut c = self.readchar();
            let mut bidi = (0i32, 0i32);
            let mut skip = true;
            let mut nesting = 1;
            loop {
                if c == EOF_CHAR {
                    return self.emit(ErrorEofMultiComment);
                }
                let nc = self.readchar();
                bidi = update_bidi(bidi, nc);
                if skip {
                    skip = false;
                } else if c == ch('#') && nc == ch('=') {
                    nesting += 1;
                    skip = true;
                } else if c == ch('=') && nc == ch('#') {
                    nesting -= 1;
                    skip = true;
                    if nesting == 0 {
                        return self.emit(if bidi != (0, 0) { ErrorBidiFormatting } else { Comment });
                    }
                }
                c = nc;
            }
        }
    }

    fn lex_greater(&mut self) -> RawToken {
        if self.accept_char('>') {
            self.accept_char('>');
            self.emit_operator_or_compound_assign(Operator, prec::BITSHIFT)
        } else if self.accept_char('=') {
            self.emit_op(Operator, prec::COMPARISON)
        } else if self.accept_char(':') {
            self.emit(Supertype)
        } else {
            self.emit_op(Gt, prec::COMPARISON)
        }
    }

    fn lex_less(&mut self) -> RawToken {
        if self.accept_char('<') {
            self.emit_operator_or_compound_assign(Operator, prec::BITSHIFT)
        } else if self.accept_char('=') {
            self.emit_op(Operator, prec::COMPARISON)
        } else if self.accept_char(':') {
            self.emit(Subtype)
        } else if self.accept_char('|') {
            self.emit_op(Operator, prec::PIPE_LT)
        } else if self.dpeekchar() == (ch('-'), ch('-')) {
            self.readchar();
            self.readchar();
            if self.accept_char('-') {
                self.emit(ErrorInvalidOperator)
            } else if self.accept_char('>') {
                self.emit_op(Operator, prec::ARROW)
            } else if self.accept_char('-') {
                self.emit(ErrorInvalidOperator)
            } else {
                self.emit_op(Operator, prec::ARROW)
            }
        } else {
            self.emit_op(Lt, prec::COMPARISON)
        }
    }

    fn lex_equal(&mut self) -> RawToken {
        if self.accept_char('=') {
            self.accept_char('=');
            self.emit_op(Operator, prec::COMPARISON)
        } else if self.accept_char('>') {
            self.emit_op(Operator, prec::PAIRARROW)
        } else {
            self.emit(Eq)
        }
    }

    fn lex_colon(&mut self) -> RawToken {
        if self.accept_char(':') {
            self.emit(DoubleColon)
        } else if self.accept_char('=') {
            self.emit(ColonEq)
        } else {
            self.emit_op(Colon, prec::COLON)
        }
    }

    fn lex_exclaim(&mut self) -> RawToken {
        if self.accept_char('=') {
            self.accept_char('=');
            self.emit_op(Operator, prec::COMPARISON)
        } else {
            self.emit(Not)
        }
    }

    fn lex_bar(&mut self) -> RawToken {
        if self.accept_char('>') {
            self.emit_op(Operator, prec::PIPE_GT)
        } else if self.accept_char('|') {
            self.emit(OrOr)
        } else {
            self.emit_operator_or_compound_assign(Operator, prec::PLUS)
        }
    }

    fn lex_plus(&mut self) -> RawToken {
        if self.accept_char('+') {
            return self.emit_op(PlusPlus, prec::PLUS);
        } else if self.accept_char('%') {
            return self.emit_wrapping_operator_or_compound_assign(PlusPct, prec::PLUS);
        }
        self.emit_operator_or_compound_assign(Plus, prec::PLUS)
    }

    fn lex_minus(&mut self) -> RawToken {
        if self.accept_char('-') {
            if self.accept_char('>') {
                return self.emit_op(LongArrow, prec::ARROW);
            } else {
                return self.emit(ErrorInvalidOperator);
            }
        } else if self.last_token != Dot && self.accept_char('>') {
            return self.emit_op(Arrow, prec::ARROW);
        } else if self.accept_char('%') {
            return self.emit_wrapping_operator_or_compound_assign(MinusPct, prec::PLUS);
        }
        self.emit_operator_or_compound_assign(Minus, prec::PLUS)
    }

    fn lex_star(&mut self) -> RawToken {
        if self.accept_char('*') {
            return self.emit(ErrorStarStar);
        } else if self.accept_char('%') {
            return self.emit_wrapping_operator_or_compound_assign(StarPct, prec::TIMES);
        }
        self.emit_operator_or_compound_assign(Star, prec::TIMES)
    }

    fn accept_number(&mut self, f: fn(u32) -> bool) -> bool {
        let mut lexed = false;
        loop {
            let (pc, ppc) = self.dpeekchar();
            if pc == ch('_') && !f(ppc) {
                return lexed;
            } else if f(pc) || pc == ch('_') {
                self.readchar();
            } else {
                return lexed;
            }
            lexed = true;
        }
    }

    fn lex_digit(&mut self, mut kind: K) -> RawToken {
        self.accept_number(is_digit);
        let (pc, ppc) = self.dpeekchar();
        if pc == ch('.') {
            if ppc == ch('.') {
                return self.emit(kind);
            } else if kind == Float {
                self.readchar();
                return self.emit(ErrorInvalidNumericConstant);
            } else if is_dottable_operator_start_char(ppc) {
                self.readchar();
                return self.emit(ErrorAmbiguousNumericConstant);
            }
            self.readchar();
            kind = Float;
            if self.accept_char('_') {
                return self.emit(ErrorInvalidNumericConstant);
            }
            let had_fraction_digs = self.accept_number(is_digit);
            let (pc, ppc) = self.dpeekchar();
            if (pc == ch('e') || pc == ch('E') || pc == ch('f')) && (is_digit(ppc) || ppc == ch('+') || ppc == ch('-') || ppc == ch('−')) {
                kind = if pc == ch('f') { Float32 } else { Float };
                self.readchar();
                self.accept_any("+-−");
                if self.accept_batch(is_digit) {
                    let (pc, ppc) = self.dpeekchar();
                    if pc == ch('.') && ppc != ch('.') && !is_dottable_operator_start_char(ppc) {
                        self.readchar();
                        return self.emit(ErrorInvalidNumericConstant);
                    }
                } else {
                    return self.emit(ErrorInvalidNumericConstant);
                }
            } else if pc == ch('.') && ppc != ch('.') && !is_dottable_operator_start_char(ppc) {
                self.readchar();
                return self.emit(ErrorInvalidNumericConstant);
            } else if !had_fraction_digs
                && (is_identifier_start_char(pc) || pc == ch('(') || pc == ch('[') || pc == ch('{') || pc == ch('@') || pc == ch('`') || pc == ch('"'))
            {
                return self.emit(ErrorAmbiguousNumericDotMultiply);
            }
        } else if (pc == ch('e') || pc == ch('E') || pc == ch('f')) && (is_digit(ppc) || ppc == ch('+') || ppc == ch('-') || ppc == ch('−')) {
            kind = if pc == ch('f') { Float32 } else { Float };
            self.readchar();
            self.accept_any("+-−");
            if self.accept_batch(is_digit) {
                let (pc, ppc) = self.dpeekchar();
                if pc == ch('.') && ppc != ch('.') && !is_dottable_operator_start_char(ppc) {
                    self.accept_char('.');
                    return self.emit(ErrorInvalidNumericConstant);
                }
            } else {
                return self.emit(ErrorInvalidNumericConstant);
            }
        } else if self.position() - self.token_start == 1 && self.chars[0] == ch('0') {
            let mut is_bin_oct_hex_int = false;
            let mut had_digits = false;
            if pc == ch('x') {
                kind = HexInt;
                let mut isfloat = false;
                self.readchar();
                had_digits = self.accept_number(is_hex);
                let (pc, ppc) = self.dpeekchar();
                if pc == ch('.') && ppc != ch('.') {
                    self.readchar();
                    had_digits |= self.accept_number(is_hex);
                    isfloat = true;
                }
                if self.accept_any("pP") {
                    kind = Float;
                    self.accept_any("+-−");
                    if !self.accept_number(is_digit) || !had_digits {
                        return self.emit(ErrorInvalidNumericConstant);
                    }
                    let (pc, ppc) = self.dpeekchar();
                    if pc == ch('.') && ppc != ch('.') && !is_dottable_operator_start_char(ppc) {
                        self.accept_batch(|c| c == ch('.') || is_digit(c));
                        return self.emit(ErrorInvalidNumericConstant);
                    }
                } else if isfloat {
                    return self.emit(ErrorHexFloatMustContainP);
                }
                is_bin_oct_hex_int = !isfloat;
            } else if pc == ch('b') {
                self.readchar();
                had_digits = self.accept_number(is_binary);
                kind = BinInt;
                is_bin_oct_hex_int = true;
            } else if pc == ch('o') {
                self.readchar();
                had_digits = self.accept_number(is_octal);
                kind = OctInt;
                is_bin_oct_hex_int = true;
            }
            if is_bin_oct_hex_int {
                let pc = self.peekchar();
                if !had_digits || is_digit(pc) || is_identifier_start_char(pc) {
                    self.accept_batch(|c| is_digit(c) || is_identifier_start_char(c));
                    return self.emit(ErrorInvalidNumericConstant);
                }
            }
        }
        self.emit(kind)
    }

    fn lex_prime(&mut self) -> RawToken {
        let lt = self.last_token;
        if lt == Identifier
            || lt.is_contextual_keyword()
            || lt.is_word_operator()
            || lt == Dot
            || lt == RParen
            || lt == RBracket
            || lt == RBrace
            || lt == Prime
            || lt == End
            || lt.is_literal()
        {
            self.emit_op(Prime, prec::QUOTE)
        } else {
            self.string_states.push(StringState { triplestr: false, raw: true, delim: ch('\''), paren_depth: 0 });
            self.emit(Prime)
        }
    }

    fn lex_amper(&mut self) -> RawToken {
        if self.accept_char('&') {
            self.emit(AndAnd)
        } else {
            self.emit_operator_or_compound_assign(Amp, prec::TIMES)
        }
    }

    fn lex_quote(&mut self) -> RawToken {
        let lt = self.last_token;
        let raw = lt == Identifier || lt.is_contextual_keyword() || lt.is_word_operator();
        let (pc, dpc) = self.dpeekchar();
        let triplestr = pc == ch('"') && dpc == ch('"');
        self.string_states.push(StringState { triplestr, raw, delim: ch('"'), paren_depth: 0 });
        if triplestr {
            self.readchar();
            self.readchar();
            self.emit(TripleDQuote)
        } else {
            self.emit(DQuote)
        }
    }

    fn string_terminates(&self, delim: u32, triplestr: bool) -> bool {
        if triplestr {
            let (c1, c2, c3) = self.peekchar3();
            c1 == delim && c2 == delim && c3 == delim
        } else {
            self.peekchar() == delim
        }
    }

    fn lex_dot(&mut self) -> RawToken {
        if self.last_token == At {
            if self.accept_char('.') && !self.accept_char('.') && is_dottable_operator_start_char(self.peekchar()) {
                self.readchar();
                return self.emit(ErrorInvalidOperator);
            }
            self.emit(Identifier)
        } else if self.last_token != Dot && is_digit(self.peekchar()) {
            self.lex_digit(Float)
        } else {
            self.emit(Dot)
        }
    }

    fn lex_backtick(&mut self) -> RawToken {
        let (pc, dpc) = self.dpeekchar();
        let triplestr = pc == ch('`') && dpc == ch('`');
        self.string_states.push(StringState { triplestr, raw: true, delim: ch('`'), paren_depth: 0 });
        if triplestr {
            self.readchar();
            self.readchar();
            self.emit(TripleBacktick)
        } else {
            self.emit(Backtick)
        }
    }

    fn lex_identifier(&mut self, mut c: u32) -> RawToken {
        let start = self.token_start;
        let mut n = 1;
        let mut ascii = c < 0x80;
        loop {
            let (pc, ppc) = self.dpeekchar();
            ascii = ascii && pc < 0x80;
            if ascii {
                if (pc == ch('!') && ppc == ch('=')) || !is_identifier_char(pc) {
                    break;
                }
            } else if grapheme_break(c, pc) {
                if (pc == ch('!') && ppc == ch('=')) || !is_identifier_char(pc) {
                    break;
                }
            } else if pc == 0x200c || pc == 0x200d {
                // ZWJ/ZWNJ only within grapheme sequences, not at end
                if pc == 0x200c || !in_ranges(tables::ZWJ_JOIN, ppc) {
                    break;
                }
            }
            c = self.readchar();
            n += 1;
        }
        if n > 10 {
            return self.emit(Identifier);
        }
        let text = std::str::from_utf8(&self.src[start..self.position()]).unwrap_or("");
        if text == "true" || text == "false" {
            return self.emit(Bool);
        }
        let k = KEYWORDS.iter().find(|(w, _)| *w == text).map_or(Identifier, |(_, k)| *k);
        self.emit(k)
    }
}

/// Grapheme break between two consecutive characters of an identifier (approximation
/// of utf8proc's stateful rules sufficient for identifiers, checked by the oracle):
/// no break before Extend/SpacingMark/ZWJ or after ZWJ before a pictograph.
fn grapheme_break(c: u32, pc: u32) -> bool {
    if pc == EOF_CHAR {
        return true;
    }
    if c == 0x200d && in_ranges(tables::ZWJ_JOIN, pc) {
        return false;
    }
    !grapheme_extends(pc)
}

fn update_bidi((mut embedding, mut isolate): (i32, i32), c: u32) -> (i32, i32) {
    if c == ch('\n') {
        embedding = 0;
        isolate = 0;
    } else if matches!(c, 0x202A | 0x202B | 0x202D | 0x202E) {
        embedding += 1;
    } else if c == 0x202C {
        embedding -= 1;
    } else if matches!(c, 0x2066..=0x2068) {
        isolate += 1;
    } else if c == 0x2069 {
        isolate -= 1;
    }
    (embedding, isolate)
}

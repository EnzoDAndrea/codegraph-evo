// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// port of the JuliaSyntax
// recursive descent parser (JuliaSyntax/src/julia/parser.jl), function by function, so
// that the green tree is the reference parser's (checked by the oracle on every file of
// the corpus). Comments of the original giving the expected trees are not repeated;
// the original is the documentation.

use super::kinds::*;
use super::stream::*;

#[derive(Clone, Copy)]
pub struct St {
    range_colon_enabled: bool,
    space_sensitive: bool,
    for_generator: bool,
    end_symbol: bool,
    whitespace_newline: bool,
    where_enabled: bool,
    paren_content_byte_index: usize,
}

impl St {
    pub fn new() -> Self {
        St {
            range_colon_enabled: true,
            space_sensitive: false,
            for_generator: false,
            end_symbol: false,
            whitespace_newline: false,
            where_enabled: true,
            paren_content_byte_index: usize::MAX,
        }
    }
    fn normal_context(self) -> Self {
        St { range_colon_enabled: true, space_sensitive: false, where_enabled: true, for_generator: false, end_symbol: false, whitespace_newline: false, ..self }
    }
    fn with_space_sensitive(self) -> Self {
        St { space_sensitive: true, whitespace_newline: false, ..self }
    }
}

impl Default for St {
    fn default() -> Self {
        Self::new()
    }
}

/// Results of the `after_parse` callbacks of `parse_brackets`.
#[derive(Default, Clone, Copy)]
struct Opts {
    needs_parameters: bool,
    is_paren_call: bool,
    is_block: bool,
    is_tuple: bool,
    is_anon_func: bool,
    needs_parse_call: bool,
    maybe_grouping_parens: bool,
    simple_interp: bool,
    num_subexprs: usize,
    delim_flags: u16,
}

pub struct P<'a> {
    pub s: ParseStream<'a>,
}

type Down = fn(&mut P, St);

fn prec_of(t: &SyntaxToken) -> u8 {
    numeric_flags(t.flags)
}
fn is_op_prec(t: &SyntaxToken, p: u8) -> bool {
    t.kind == Operator && prec_of(t) == p
}
fn is_prec_pair(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::PAIRARROW)
}
fn is_prec_arrow(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::ARROW) || t.kind == LongArrow
}
fn is_prec_lazy_or(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::LAZYOR) || t.kind == OrOr
}
fn is_prec_lazy_and(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::LAZYAND) || t.kind == AndAnd
}
fn is_prec_comparison(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::COMPARISON) || matches!(t.kind, Subtype | Supertype | In | Isa | Lt | Gt | ElementOf)
}
fn is_prec_pipe_lt(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::PIPE_LT)
}
fn is_prec_pipe_gt(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::PIPE_GT)
}
fn is_prec_colon(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::COLON) || t.kind == DotDot
}
fn is_prec_plus(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::PLUS) || matches!(t.kind, Plus | PlusPct | Minus | MinusPct | PlusMinus | MinusPlus | Dollar | PlusPlus)
}
fn is_prec_bitshift(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::BITSHIFT)
}
fn is_prec_times(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::TIMES) || matches!(t.kind, Star | StarPct | StarOp | Amp)
}
fn is_prec_rational(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::RATIONAL)
}
fn is_prec_power(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::POWER)
}
fn is_prec_quote(t: &SyntaxToken) -> bool {
    is_op_prec(t, prec::QUOTE) || t.kind == Prime
}
fn is_prec_compound_assign(t: &SyntaxToken) -> bool {
    t.kind.is_operator() && prec_of(t) == prec::COMPOUND_ASSIGN
}

fn is_syntactic_unary_op(k: K) -> bool {
    matches!(k, Dollar | Amp | DoubleColon)
}
fn is_type_operator(k: K, isdot: bool) -> bool {
    matches!(k, Subtype | Supertype) && !isdot
}
fn is_unary_op(k: K, isdot: bool) -> bool {
    (matches!(k, Subtype | Supertype) && !isdot)
        || matches!(k, Plus | PlusPct | Minus | MinusPct | Not | Tilde | NotU | Sqrt | Cbrt | Fourthroot | StarOp | PlusMinus | MinusPlus)
}
fn is_both_unary_and_binary(k: K, isdot: bool) -> bool {
    matches!(k, Plus | PlusPct | Minus | MinusPct | StarOp | PlusMinus | MinusPlus) || (matches!(k, Dollar | Amp | Tilde) && !isdot)
}
fn is_string_macro_suffix(k: K) -> bool {
    k == Identifier || k.is_keyword() || k.is_word_operator() || k.is_number()
}
fn is_valid_identifier(k: K) -> bool {
    !(k.is_syntactic_operator() || matches!(k, Question | DotPrime))
}
fn is_block_form(k: K) -> bool {
    matches!(k, Block | Quote | If | For | While | Let | Function | Macro | Abstract | Primitive | Struct | Typegroup | Try | Module)
}

fn dotted(k: K) -> K {
    match k {
        OrOr => DotOrOr,
        AndAnd => DotAndAnd,
        Eq => DotEq,
        OpEq => DotOpEq,
        _ => k,
    }
}

impl<'a> P<'a> {
    pub fn new(text: &'a str) -> Self {
        P { s: ParseStream::new(text, (1, 15)) }
    }

    // --- ParseState wrappers -------------------------------------------------------
    fn peek(&self, ps: St, n: usize) -> K {
        self.s.peek(n, ps.whitespace_newline)
    }
    fn peek_nl(&self, n: usize, skip_newlines: bool) -> K {
        self.s.peek(n, skip_newlines)
    }
    fn peek_token(&self, ps: St, n: usize) -> SyntaxToken {
        self.s.peek_token(n, ps.whitespace_newline)
    }
    fn bump(&mut self, ps: St, flags: u16) -> Pos {
        self.s.bump(flags, ps.whitespace_newline, None)
    }
    fn bump_remap(&mut self, ps: St, flags: u16, remap: K) -> Pos {
        self.s.bump(flags, ps.whitespace_newline, remap)
    }
    fn bump_error(&mut self, ps: St, flags: u16) -> Pos {
        self.s.bump_error(flags, ps.whitespace_newline, None)
    }
    fn bump_trivia(&mut self) -> Pos {
        self.s.bump_trivia(true)
    }
    fn position(&self) -> Pos {
        self.s.position()
    }
    fn emit(&mut self, mark: Pos, kind: K, flags: u16) -> Pos {
        self.s.emit(mark, kind, flags)
    }
    fn emit_err(&mut self, mark: Pos, kind: K, flags: u16) -> Pos {
        self.s.emit_error(mark, kind, flags)
    }
    fn invisible_error(&mut self, flags: u16) -> Pos {
        self.s.diag();
        self.s.bump_invisible(Error, flags)
    }
    fn peek_behind(&self) -> Behind {
        self.s.peek_behind(true, true)
    }

    /// (isdotted, isassign, token)
    fn peek_dotted_op_token(&self, ps: St) -> (bool, bool, SyntaxToken) {
        let mut t = self.peek_token(ps, 1);
        let mut isdotted = t.kind == Dot;
        if isdotted {
            let t2 = self.peek_token(ps, 2);
            if t2.preceding_whitespace || !t2.kind.is_operator() {
                isdotted = false;
            } else if t2.kind == Dot && self.peek(ps, 3) == Dot {
                isdotted = false;
            } else {
                t = t2;
            }
        }
        let isassign = is_prec_compound_assign(&t);
        (isdotted, isassign, t)
    }

    fn bump_dotted(&mut self, ps: St, isdot: bool, t: SyntaxToken, flags: u16, emit_dot_node: bool, remap_kind: K) -> Pos {
        let mark = self.position();
        let dotmark = mark;
        if isdot {
            self.bump(ps, TRIVIA_FLAG);
            if t.kind == Dot {
                self.bump(ps, TRIVIA_FLAG);
                let pos = self.emit(dotmark, DotsIdentifier, set_numeric_flags(2));
                let nt = self.peek_token(ps, 1);
                if nt.kind.is_operator() && !nt.preceding_whitespace && !matches!(nt.kind, Colon | DoubleColon | Dollar | Prime) {
                    self.invisible_error(TRIVIA_FLAG);
                }
                return pos;
            }
        }
        if matches!(t.kind, PlusPct | MinusPct | StarPct) && self.s.version < (1, 14) {
            self.emit_err(mark, Error, EMPTY_FLAGS);
        }
        let mut pos = self.bump_remap(ps, flags, remap_kind);
        if isdot && emit_dot_node {
            pos = self.emit(dotmark, Dot, EMPTY_FLAGS);
        }
        pos
    }

    // --- utils --------------------------------------------------------------------
    fn bump_closing_token(&mut self, ps: St, closing: K) {
        if self.peek(ps, 1) == closing {
            self.bump_trivia();
            self.bump(ps, TRIVIA_FLAG);
            return;
        }
        let mark = self.position();
        self.s.diag();
        loop {
            let k = self.peek(ps, 1);
            if is_closing_token(ps, k) && !matches!(k, Comma | Semicolon) {
                break;
            }
            self.bump(ps, EMPTY_FLAGS);
        }
        self.emit(mark, Error, TRIVIA_FLAG);
        if self.peek(ps, 1) == closing {
            self.bump(ps, TRIVIA_FLAG);
        }
    }

    fn recover(&mut self, ps: St, is_closer: fn(St, K) -> bool, flags: u16, mark: Option<Pos>) {
        let mark = mark.unwrap_or_else(|| self.position());
        loop {
            let k = self.peek(ps, 1);
            if k == EndMarker {
                self.invisible_error(TRIVIA_FLAG);
                break;
            } else if is_closer(ps, k) {
                break;
            }
            self.bump(ps, EMPTY_FLAGS);
        }
        self.emit_err(mark, Error, flags);
    }

    fn min_supported_version(&mut self, min: (u32, u32), mark: Pos) {
        if self.s.version < min {
            self.emit_err(mark, Error, EMPTY_FLAGS);
        }
    }

    fn bump_disallowed_space(&mut self, ps: St) {
        if self.peek_token(ps, 1).preceding_whitespace {
            self.s.bump_trivia_error(TRIVIA_FLAG, false);
        }
    }

    fn bump_semicolon_trivia(&mut self, ps: St) {
        while matches!(self.peek(ps, 1), Semicolon | NewlineWs) {
            self.bump(ps, TRIVIA_FLAG);
        }
    }

    fn is_initial_reserved_word(&self, ps: St, k: K) -> bool {
        let is_iresword = matches!(
            k,
            Begin | While | If | For | Try | Return | Break | Continue | Function | Macro | Quote | Let | Local | Global | Const | Do | Struct | Typegroup | Module | Baremodule | Using | Import | Export
        );
        if k == Begin && ps.end_symbol {
            return false;
        }
        if k == Typegroup && self.s.version < (1, 14) {
            return false;
        }
        is_iresword
    }

    fn peek_initial_reserved_words(&self, ps: St) -> bool {
        let k = self.peek(ps, 1);
        if self.is_initial_reserved_word(ps, k) {
            true
        } else if k.is_contextual_keyword() {
            let k2 = self.peek_nl(2, false);
            (k == Mutable && k2 == Struct) || (k == Primitive && k2 == Type) || (k == Abstract && k2 == Type)
        } else if k == Typegroup && self.s.version < (1, 14) {
            let k2 = self.peek_nl(2, false);
            matches!(k2, Struct | Mutable | Abstract | Primitive | At | DQuote | TripleDQuote)
        } else {
            false
        }
    }

    fn was_eventually_call(&self) -> bool {
        let mut p = self.s.peek_behind_pos(true, true);
        loop {
            let b = self.s.peek_behind_at(p);
            if b.kind == Call {
                return true;
            } else if b.kind == Where || b.kind == Parens || (b.kind == DoubleColon && b.flags & (3 << 3) == INFIX_FLAG) {
                if b.kind == DoubleColon {
                    let p_last = self.s.last_child_position(p);
                    if p == p_last {
                        return false;
                    }
                }
                p = self.s.first_child_position(p);
            } else {
                return false;
            }
        }
    }

    // --- parser -------------------------------------------------------------------
    fn parse_lto_r(&mut self, ps: St, down: Down, is_op: fn(&SyntaxToken) -> bool) {
        let mark = self.position();
        down(self, ps);
        loop {
            let (isdot, isassign, tk) = self.peek_dotted_op_token(ps);
            if !(is_op(&tk) && !isassign) {
                break;
            }
            if isdot {
                self.bump(ps, TRIVIA_FLAG);
            }
            self.bump_remap(ps, EMPTY_FLAGS, Identifier);
            down(self, ps);
            self.emit(mark, if isdot { Dotcall } else { Call }, INFIX_FLAG);
        }
    }

    fn parse_rto_l(&mut self, ps: St, down: Down, is_op: fn(&SyntaxToken) -> bool, this: Down) {
        let mark = self.position();
        down(self, ps);
        let (isdot, isassign, tk) = self.peek_dotted_op_token(ps);
        if is_op(&tk) && !isassign {
            self.bump_dotted(ps, isdot, tk, EMPTY_FLAGS, false, Identifier);
            this(self, ps);
            self.emit(mark, if isdot { Dotcall } else { Call }, INFIX_FLAG);
        }
    }

    fn parse_nary(&mut self, ps: St, down: Down, delimiters: &[K], closing: &[K]) -> bool {
        self.bump_trivia();
        let k = self.peek(ps, 1);
        if closing.contains(&k) {
            return true;
        }
        let mut n_delims = 0;
        if !delimiters.contains(&k) {
            down(self, ps);
        }
        while delimiters.contains(&self.peek(ps, 1)) {
            self.bump(ps, TRIVIA_FLAG);
            n_delims += 1;
            let k = self.peek(ps, 1);
            if k == EndMarker || closing.contains(&k) {
                break;
            } else if delimiters.contains(&k) {
                continue;
            }
            down(self, ps);
        }
        n_delims != 0
    }

    pub fn parse_toplevel(&mut self, ps: St) {
        let mark = self.position();
        loop {
            if self.peek_nl(1, true) == EndMarker {
                self.bump_trivia();
                break;
            } else {
                self.bump_trivia();
                self.parse_stmts(ps);
            }
        }
        self.emit(mark, Toplevel, EMPTY_FLAGS);
    }

    fn parse_block(&mut self, ps: St, down: Down, mark: Option<Pos>) {
        let mark = mark.unwrap_or_else(|| self.position());
        self.parse_block_inner(ps, down);
        self.emit(mark, Block, EMPTY_FLAGS);
    }

    fn parse_block_inner(&mut self, ps: St, down: Down) -> bool {
        self.parse_nary(ps, down, &[NewlineWs, Semicolon], &[End, Else, Elseif, Catch, Finally])
    }

    fn parse_stmts(&mut self, ps: St) {
        let mark = self.position();
        let do_emit = self.parse_nary(ps, |p, ps| p.parse_public(ps), &[Semicolon], &[NewlineWs]);
        let junk_mark = self.position();
        while !matches!(self.peek(ps, 1), EndMarker | NewlineWs) {
            self.bump(ps, EMPTY_FLAGS);
        }
        if junk_mark != self.position() {
            self.emit_err(junk_mark, Error, TRIVIA_FLAG);
        }
        if do_emit {
            self.emit(mark, Toplevel, TOPLEVEL_SEMICOLONS_FLAG);
        }
    }

    fn parse_public(&mut self, ps: St) {
        if self.s.version >= (1, 11) && self.peek(ps, 1) == Public {
            if matches!(self.peek(ps, 2), LParen | Eq | LBracket) {
                self.s.diag();
            } else {
                return self.parse_resword(ps);
            }
        }
        self.parse_docstring(ps, |p, ps| p.parse_eq(ps));
    }

    fn parse_docstring(&mut self, ps: St, down: Down) {
        let mark = self.position();
        down(self, ps);
        if self.peek_behind().kind == StringN {
            let mut is_doc = true;
            let k = self.peek(ps, 1);
            if is_closing_token(ps, k) {
                is_doc = false;
            } else if k == NewlineWs {
                let k2 = self.peek(ps, 2);
                if is_closing_token(ps, k2) || k2 == NewlineWs {
                    is_doc = false;
                } else {
                    self.bump(ps, TRIVIA_FLAG);
                }
            }
            if is_doc {
                down(self, ps);
                self.emit(mark, Doc, EMPTY_FLAGS);
            }
        }
    }

    fn parse_eq(&mut self, ps: St) {
        self.parse_assignment(ps, |p, ps| {
            p.parse_comma(ps, true);
        });
    }

    fn parse_eq_star(&mut self, ps: St) {
        let k = self.peek(ps, 1);
        let k2 = self.peek(ps, 2);
        if (k.is_literal() || k == Identifier) && matches!(k2, Comma | RParen | RBrace | RBracket) {
            self.bump(ps, EMPTY_FLAGS);
        } else {
            self.parse_assignment(ps, |p, ps| p.parse_pair(ps));
        }
    }

    fn parse_assignment(&mut self, ps: St, down: Down) {
        let mark = self.position();
        down(self, ps);
        self.parse_assignment_with_initial_ex(ps, mark, down);
    }

    fn parse_assignment_with_initial_ex(&mut self, ps: St, mark: Pos, down: Down) {
        let (isdot, is_compound_assignment, t) = self.peek_dotted_op_token(ps);
        let mut k = t.kind;
        if !k.is_prec_assignment() && !is_compound_assignment {
            return;
        }
        if k == Tilde {
            if ps.space_sensitive && t.preceding_whitespace && !self.peek_token(ps, 2).preceding_whitespace {
                return;
            }
            self.bump_dotted(ps, isdot, t, EMPTY_FLAGS, false, Identifier);
            self.bump_trivia();
            self.parse_assignment(ps, down);
            self.emit(mark, if isdot { Dotcall } else { Call }, INFIX_FLAG);
        } else {
            let is_short_form_func = k == Eq && !isdot && self.was_eventually_call();
            if is_compound_assignment {
                self.bump_trivia();
                self.bump_dotted(ps, isdot, t, EMPTY_FLAGS, false, Identifier);
                self.bump(ps, TRIVIA_FLAG);
                k = OpEq;
            } else {
                self.bump_dotted(ps, isdot, t, TRIVIA_FLAG, false, None);
            }
            self.bump_trivia();
            self.parse_assignment(ps, down);
            let tflags = t.flags & !NUMERIC_FLAGS;
            if is_short_form_func {
                self.emit(mark, Function, SHORT_FORM_FUNCTION_FLAG);
            } else {
                self.emit(mark, if isdot { dotted(k) } else { k }, tflags);
            }
        }
    }

    fn parse_comma(&mut self, ps: St, do_emit: bool) -> usize {
        let mark = self.position();
        let mut n_commas = 0;
        self.parse_pair(ps);
        loop {
            if self.peek(ps, 1) != Comma {
                if do_emit && n_commas >= 1 {
                    self.emit(mark, Tuple, EMPTY_FLAGS);
                }
                return n_commas;
            }
            self.bump(ps, TRIVIA_FLAG);
            n_commas += 1;
            if self.peek_token(ps, 1).kind == Eq {
                continue;
            }
            self.parse_pair(ps);
        }
    }

    fn parse_pair(&mut self, ps: St) {
        self.parse_rto_l(ps, |p, ps| p.parse_cond(ps), is_prec_pair, |p, ps| p.parse_pair(ps));
    }

    fn parse_cond(&mut self, ps: St) {
        let mark = self.position();
        self.parse_arrow(ps);
        let t = self.peek_token(ps, 1);
        if t.kind != Question {
            return;
        }
        if !t.preceding_whitespace {
            self.invisible_error(TRIVIA_FLAG);
        }
        self.bump(ps, TRIVIA_FLAG);
        let t = self.peek_token(ps, 1);
        if !t.preceding_whitespace {
            self.invisible_error(TRIVIA_FLAG);
        }
        self.parse_eq_star(St { range_colon_enabled: false, ..ps });
        let t = self.peek_token(ps, 1);
        if !t.preceding_whitespace {
            self.invisible_error(TRIVIA_FLAG);
        }
        if t.kind == Colon {
            self.bump(ps, TRIVIA_FLAG);
        } else {
            self.invisible_error(TRIVIA_FLAG);
        }
        let t = self.s.peek_token(1, true);
        if !t.preceding_whitespace {
            self.invisible_error(TRIVIA_FLAG);
        }
        if is_block_continuation_keyword(ps, t.kind) {
            self.invisible_error(TRIVIA_FLAG);
            self.emit(mark, If, EMPTY_FLAGS);
            return;
        }
        self.parse_eq_star(ps);
        self.emit(mark, Question, EMPTY_FLAGS);
    }

    fn parse_arrow(&mut self, ps: St) {
        let mark = self.position();
        self.parse_or(ps);
        let (isdot, _isassign, t) = self.peek_dotted_op_token(ps);
        let k = t.kind;
        if is_prec_arrow(&t) {
            if t.kind == LongArrow && !isdot {
                self.bump(ps, TRIVIA_FLAG);
                self.parse_arrow(ps);
                self.emit(mark, k, t.flags & !NUMERIC_FLAGS);
            } else {
                self.bump_dotted(ps, isdot, t, EMPTY_FLAGS, false, Identifier);
                self.parse_arrow(ps);
                self.emit(mark, if isdot { Dotcall } else { Call }, INFIX_FLAG);
            }
        }
    }

    fn parse_lazy_cond(&mut self, ps: St, down: Down, is_op: fn(&SyntaxToken) -> bool, this: Down) {
        let mark = self.position();
        down(self, ps);
        let (isdot, _isassign, t) = self.peek_dotted_op_token(ps);
        let k = t.kind;
        if is_op(&t) {
            self.bump_dotted(ps, isdot, t, TRIVIA_FLAG, false, None);
            this(self, ps);
            self.emit(mark, if isdot { dotted(k) } else { k }, t.flags & !NUMERIC_FLAGS);
            if isdot {
                self.min_supported_version((1, 7), mark);
            }
        }
    }

    fn parse_or(&mut self, ps: St) {
        self.parse_lazy_cond(ps, |p, ps| p.parse_and(ps), is_prec_lazy_or, |p, ps| p.parse_or(ps));
    }

    fn parse_and(&mut self, ps: St) {
        self.parse_lazy_cond(ps, |p, ps| p.parse_comparison(ps, false), is_prec_lazy_and, |p, ps| p.parse_and(ps));
    }

    fn parse_comparison(&mut self, ps: St, subtype_comparison: bool) {
        let mark = self.position();
        if subtype_comparison && self.peek(ps, 1).is_reserved_word() {
            self.bump(ps, EMPTY_FLAGS);
            self.emit_err(mark, Error, EMPTY_FLAGS);
        } else {
            self.parse_pipe_lt(ps);
        }
        let mut n_comparisons = 0;
        let mut op_pos = NO_POSITION;
        let mut op_dotted = false;
        let (initial_dot, _ia, initial_tok) = self.peek_dotted_op_token(ps);
        loop {
            let (isdot, _isassign, t) = self.peek_dotted_op_token(ps);
            if !is_prec_comparison(&t) {
                break;
            }
            n_comparisons += 1;
            op_dotted = isdot;
            op_pos = self.bump_dotted(ps, isdot, t, EMPTY_FLAGS, true, Identifier);
            self.parse_pipe_lt(ps);
        }
        if n_comparisons == 1 {
            if is_type_operator(initial_tok.kind, initial_dot) {
                self.s.reset_node(op_pos, Option::None, Some(TRIVIA_FLAG));
                self.emit(mark, initial_tok.kind, EMPTY_FLAGS);
            } else {
                if op_dotted {
                    self.s.reset_node(op_pos, Some(Tombstone), Some(TRIVIA_FLAG));
                }
                self.emit(mark, if op_dotted { Dotcall } else { Call }, INFIX_FLAG);
            }
        } else if n_comparisons > 1 {
            self.emit(mark, Comparison, EMPTY_FLAGS);
        }
    }

    fn parse_pipe_lt(&mut self, ps: St) {
        self.parse_rto_l(ps, |p, ps| p.parse_pipe_gt(ps), is_prec_pipe_lt, |p, ps| p.parse_pipe_lt(ps));
    }

    fn parse_pipe_gt(&mut self, ps: St) {
        self.parse_lto_r(ps, |p, ps| p.parse_range(ps), is_prec_pipe_gt);
    }

    fn parse_range(&mut self, ps: St) {
        let mark = self.position();
        self.parse_invalid_ops(ps);
        let (initial_dot, _, initial_tok) = self.peek_dotted_op_token(ps);
        let initial_kind = initial_tok.kind;
        if initial_kind != Colon && (is_prec_colon(&initial_tok) || (initial_dot && initial_kind == Dot)) {
            self.bump_dotted(ps, initial_dot, initial_tok, EMPTY_FLAGS, false, Identifier);
            self.parse_invalid_ops(ps);
            self.emit(mark, if initial_dot && initial_kind != Dot { Dotcall } else { Call }, INFIX_FLAG);
        } else if initial_kind == Colon && ps.range_colon_enabled {
            let mut n_colons = 0;
            while self.peek(ps, 1) == Colon {
                if ps.space_sensitive && self.peek_token(ps, 1).preceding_whitespace && !self.peek_token(ps, 2).preceding_whitespace {
                    break;
                }
                let t2 = self.peek_token(ps, 2);
                if matches!(t2.kind, Lt | Gt) && !t2.preceding_whitespace {
                    self.s.bump_trivia(false);
                    let emark = self.position();
                    self.bump_remap(ps, EMPTY_FLAGS, Identifier);
                    self.bump_remap(ps, EMPTY_FLAGS, Identifier);
                    self.emit_err(emark, Error, EMPTY_FLAGS);
                    self.parse_invalid_ops(ps);
                    self.emit(mark, Call, INFIX_FLAG);
                    break;
                }
                n_colons += 1;
                self.bump_remap(ps, if n_colons == 1 { EMPTY_FLAGS } else { TRIVIA_FLAG }, Identifier);
                let had_newline = self.peek(ps, 1) == NewlineWs;
                let t = self.peek_token(ps, 1);
                if is_closing_token(ps, t.kind) {
                    self.invisible_error(EMPTY_FLAGS);
                    self.emit(mark, Call, INFIX_FLAG);
                    self.s.diag();
                    return;
                }
                if had_newline {
                    self.s.diag();
                    self.s.bump_invisible(Error, EMPTY_FLAGS);
                    self.emit(mark, Call, INFIX_FLAG);
                    return;
                }
                self.parse_invalid_ops(ps);
                if n_colons == 2 {
                    self.emit(mark, Call, INFIX_FLAG);
                    n_colons = 0;
                }
            }
            if n_colons > 0 {
                self.emit(mark, Call, INFIX_FLAG);
            }
        }
        if self.peek(ps, 1) == Dot && self.peek(ps, 2) == Dot && self.peek(ps, 3) == Dot {
            self.bump(ps, TRIVIA_FLAG);
            self.bump(ps, TRIVIA_FLAG);
            self.bump(ps, TRIVIA_FLAG);
            self.emit(mark, Splat, EMPTY_FLAGS);
        }
    }

    fn parse_invalid_ops(&mut self, ps: St) {
        let mark = self.position();
        self.parse_expr(ps);
        loop {
            let (isdot, _isassign, t) = self.peek_dotted_op_token(ps);
            if !matches!(t.kind, ErrorInvalidOperator | ErrorStarStar) {
                break;
            }
            self.bump_trivia();
            self.bump_dotted(ps, isdot, t, EMPTY_FLAGS, false, None);
            self.parse_expr(ps);
            self.emit(mark, if isdot { Dotcall } else { Call }, INFIX_FLAG);
        }
    }

    fn parse_expr(&mut self, ps: St) {
        self.parse_with_chains(ps, |p, ps| p.parse_term(ps), is_prec_plus, &[Plus, PlusPct, PlusPlus]);
    }

    fn parse_term(&mut self, ps: St) {
        self.parse_with_chains(ps, |p, ps| p.parse_rational(ps), is_prec_times, &[Star, StarPct]);
    }

    fn parse_with_chains(&mut self, ps: St, down: Down, is_op: fn(&SyntaxToken) -> bool, chain_ops: &[K]) {
        let mark = self.position();
        down(self, ps);
        loop {
            let (isdot, isassign, t) = self.peek_dotted_op_token(ps);
            if !(is_op(&t) && !isassign) {
                break;
            }
            if ps.space_sensitive && t.preceding_whitespace && is_both_unary_and_binary(t.kind, isdot) && !self.peek_token(ps, 2).preceding_whitespace {
                break;
            }
            self.bump_dotted(ps, isdot, t, EMPTY_FLAGS, false, Identifier);
            down(self, ps);
            if chain_ops.contains(&t.kind) && !isdot {
                self.parse_chain(ps, down, t.kind);
            }
            self.emit(mark, if isdot { Dotcall } else { Call }, INFIX_FLAG);
        }
    }

    fn parse_chain(&mut self, ps: St, down: Down, op_kind: K) {
        loop {
            let (isdot, _isassign, t) = self.peek_dotted_op_token(ps);
            if t.kind != op_kind || isdot {
                break;
            }
            if ps.space_sensitive && t.preceding_whitespace && is_both_unary_and_binary(t.kind, false) && !self.peek_token(ps, 2).preceding_whitespace {
                break;
            }
            self.bump(ps, TRIVIA_FLAG);
            down(self, ps);
        }
    }

    fn parse_rational(&mut self, ps: St) {
        self.parse_lto_r(ps, |p, ps| p.parse_shift(ps), is_prec_rational);
    }

    fn parse_shift(&mut self, ps: St) {
        self.parse_lto_r(ps, |p, ps| p.parse_unary_subtype(ps), is_prec_bitshift);
    }

    fn parse_unary_subtype(&mut self, ps: St) {
        let t = self.peek_token(ps, 1);
        if is_type_operator(t.kind, false) {
            let k2 = self.peek(ps, 2);
            if is_closing_token(ps, k2) || matches!(k2, NewlineWs | Eq) {
                self.bump(ps, EMPTY_FLAGS);
            } else if matches!(k2, LBrace | LParen) {
                self.parse_where(ps, |p, ps| p.parse_juxtapose(ps));
            } else {
                let mark = self.position();
                self.bump(ps, TRIVIA_FLAG);
                self.parse_unary_subtype(ps);
                self.emit(mark, t.kind, PREFIX_OP_FLAG);
            }
        } else {
            self.parse_where(ps, |p, ps| p.parse_juxtapose(ps));
        }
    }

    fn parse_where_chain(&mut self, ps0: St, mark: Pos) {
        let ps = St { where_enabled: false, ..ps0 };
        while self.peek(ps, 1) == Where {
            self.bump(ps, TRIVIA_FLAG);
            self.bump_trivia();
            let k = self.peek(ps, 1);
            if k == LBrace {
                let m = self.position();
                self.bump(ps, TRIVIA_FLAG);
                let (ckind, cflags, dim) = self.parse_cat(ps, RBrace, ps.end_symbol);
                self.emit_braces(m, ckind, cflags, dim);
                self.emit(mark, Where, EMPTY_FLAGS);
            } else {
                self.parse_comparison(ps, false);
                self.emit(mark, Where, EMPTY_FLAGS);
            }
        }
    }

    fn parse_where(&mut self, ps: St, down: Down) {
        let mark = self.position();
        down(self, ps);
        if ps.where_enabled && self.peek(ps, 1) == Where {
            self.parse_where_chain(ps, mark);
        }
    }

    fn parse_juxtapose(&mut self, ps: St) {
        let mark = self.position();
        self.parse_unary(ps);
        let mut n_terms = 1;
        loop {
            let t = self.peek_token(ps, 1);
            let k = t.kind;
            let prev_k = self.peek_behind().kind;
            let mut is_juxtapose = false;
            if !t.preceding_whitespace
                && (prev_k.is_number()
                    || (!k.is_number() && k != At && !(is_block_form(prev_k) || is_syntactic_unary_op(prev_k) || self.is_initial_reserved_word(ps, prev_k))))
                && (!k.is_operator() || k.is_radical_op())
                && !is_closing_token(ps, k)
                && k != ErrorInvalidOperator
                && k != ErrorStarStar
            {
                if prev_k == StringN || k.is_string_delim() {
                    self.invisible_error(TRIVIA_FLAG);
                    is_juxtapose = true;
                } else if !self.is_initial_reserved_word(ps, k) {
                    is_juxtapose = true;
                }
            }
            if !is_juxtapose {
                break;
            }
            if t.kind.is_radical_op() {
                self.parse_unary(ps);
            } else {
                self.parse_factor(ps);
            }
            n_terms += 1;
        }
        if n_terms > 1 {
            self.emit(mark, Juxtapose, EMPTY_FLAGS);
        }
    }

    fn parse_unary(&mut self, ps: St) {
        let mark = self.position();
        self.bump_trivia();
        let (op_dotted, _op_isassign, op_t) = self.peek_dotted_op_token(ps);
        let op_k = op_t.kind;
        if !op_k.is_operator()
            || op_k.is_word_operator()
            || matches!(op_k, Colon | Prime | DotPrime)
            || (is_syntactic_unary_op(op_k) && !op_dotted)
            || op_k.is_syntactic_operator()
        {
            self.parse_factor(ps);
            return;
        }
        let t2 = self.peek_token(ps, 2 + op_dotted as usize);
        let k2 = t2.kind;
        if matches!(op_k, Minus | Plus) && !op_dotted {
            if !t2.preceding_whitespace && (matches!(k2, Integer | Float | Float32) || (op_k == Plus && matches!(k2, BinInt | HexInt | OctInt))) {
                let t3 = self.peek_token(ps, 3);
                if is_prec_power(&t3) || matches!(t3.kind, LBracket | LBrace) {
                    self.bump_remap(ps, EMPTY_FLAGS, Identifier);
                    self.parse_factor(ps);
                    self.emit(mark, Call, PREFIX_OP_FLAG);
                } else {
                    self.s.bump_glue(k2, EMPTY_FLAGS);
                    self.parse_factor_with_initial_ex(ps, mark);
                }
                return;
            }
        }
        if is_closing_token(ps, k2) || matches!(k2, NewlineWs | Eq) {
            self.parse_atom(ps, true, false);
        } else if k2 == LBrace || (!is_unary_op(op_k, op_dotted) && k2 == LParen) {
            self.parse_factor(ps);
        } else if k2 == LParen {
            let op_pos = self.bump_dotted(ps, op_dotted, op_t, EMPTY_FLAGS, true, Identifier);
            let space_before_paren = t2.preceding_whitespace;
            let mut ws_error_pos = NO_POSITION;
            if space_before_paren {
                let ws_mark = self.position();
                self.bump_trivia();
                ws_error_pos = self.emit(ws_mark, Tombstone, EMPTY_FLAGS);
            }
            let mark_before_paren = self.position();
            self.bump(ps, TRIVIA_FLAG);
            let initial_semi = self.peek_nl(1, true) == Semicolon;
            let opts = self.parse_brackets(ps, RParen, true, false, &mut |_p, had_commas, had_splat, num_semis, num_subexprs| {
                let is_paren_call = had_commas
                    || had_splat
                    || (initial_semi && num_subexprs > 0)
                    || (initial_semi && num_semis == 1)
                    || (num_semis == 0 && num_subexprs == 0);
                Opts { needs_parameters: is_paren_call, is_paren_call, is_block: !is_paren_call && num_semis > 0, ..Default::default() }
            });
            if opts.is_paren_call {
                if space_before_paren {
                    self.s.reset_node(ws_error_pos, Some(Error), Option::None);
                    self.s.diag();
                }
                if is_type_operator(op_k, op_dotted) {
                    self.emit(mark, op_k, opts.delim_flags);
                    self.s.reset_node(op_pos, Some(op_k), Some(TRIVIA_FLAG));
                } else {
                    self.emit(mark, Call, opts.delim_flags);
                }
                self.parse_call_chain(ps, mark, false);
                self.parse_factor_with_initial_ex(ps, mark);
            } else {
                if opts.is_block {
                    self.emit(mark_before_paren, Block, PARENS_FLAG);
                } else {
                    self.emit(mark_before_paren, Parens, EMPTY_FLAGS);
                }
                self.parse_call_chain(ps, mark_before_paren, false);
                self.parse_factor_with_initial_ex(ps, mark_before_paren);
                if is_type_operator(op_k, op_dotted) {
                    self.emit(mark, op_k, PREFIX_OP_FLAG);
                    self.s.reset_node(op_pos, Some(op_k), Some(TRIVIA_FLAG));
                } else if op_dotted {
                    self.emit(mark, Dotcall, PREFIX_OP_FLAG);
                    self.s.reset_node(op_pos, Some(Tombstone), Option::None);
                } else {
                    self.emit(mark, Call, PREFIX_OP_FLAG);
                }
            }
        } else {
            let op_pos;
            if is_unary_op(op_k, op_dotted) {
                op_pos = self.bump_dotted(ps, op_dotted, op_t, EMPTY_FLAGS, false, Identifier);
            } else {
                self.bump_dotted(ps, op_dotted, op_t, EMPTY_FLAGS, true, Identifier);
                op_pos = self.emit_err(mark, Error, EMPTY_FLAGS);
            }
            self.parse_unary(ps);
            if is_type_operator(op_k, op_dotted) {
                self.s.reset_node(op_pos, Option::None, Some(TRIVIA_FLAG));
                self.emit(mark, op_k, PREFIX_OP_FLAG);
            } else {
                self.emit(mark, if op_dotted { Dotcall } else { Call }, PREFIX_OP_FLAG);
            }
        }
    }

    fn parse_factor(&mut self, ps: St) {
        let mark = self.position();
        self.parse_call(ps);
        self.parse_factor_with_initial_ex(ps, mark);
    }

    fn parse_factor_with_initial_ex(&mut self, ps: St, mark: Pos) {
        self.parse_decl_with_initial_ex(ps, mark);
        let (isdot, isassign, t) = self.peek_dotted_op_token(ps);
        if is_prec_power(&t) && !isassign {
            self.bump_dotted(ps, isdot, t, EMPTY_FLAGS, false, Identifier);
            self.parse_factor_after(ps);
            self.emit(mark, if isdot { Dotcall } else { Call }, INFIX_FLAG);
        }
    }

    fn parse_factor_after(&mut self, ps: St) {
        self.parse_rto_l(ps, |p, ps| p.parse_juxtapose(ps), is_prec_power, |p, ps| p.parse_factor_after(ps));
    }

    fn parse_decl_with_initial_ex(&mut self, ps: St, mark: Pos) {
        while self.peek(ps, 1) == DoubleColon {
            self.bump(ps, TRIVIA_FLAG);
            self.parse_where(ps, |p, ps| p.parse_call(ps));
            self.emit(mark, DoubleColon, INFIX_FLAG);
        }
        if self.peek(ps, 1) == Arrow {
            let kb = self.peek_behind().kind;
            if kb == Tuple || kb == Where {
            } else {
                self.emit(mark, Tuple, EMPTY_FLAGS);
            }
            self.bump(ps, TRIVIA_FLAG);
            self.parse_eq_star(ps);
            self.emit(mark, Arrow, EMPTY_FLAGS);
        }
    }

    fn parse_call(&mut self, ps: St) {
        if self.peek_initial_reserved_words(ps) {
            self.parse_resword(ps);
        } else {
            let mark = self.position();
            self.parse_unary_prefix(ps, false);
            self.parse_call_chain(ps, mark, false);
        }
    }

    fn parse_unary_prefix(&mut self, ps: St, has_unary_prefix: bool) {
        let mark = self.position();
        let (isdot, _isassign, t) = self.peek_dotted_op_token(ps);
        let k = t.kind;
        if is_syntactic_unary_op(k) && !isdot {
            let k2 = self.peek(ps, 2);
            if matches!(k, Amp | Dollar) && (is_closing_token(ps, k2) || k2 == NewlineWs) {
                self.bump(ps, EMPTY_FLAGS);
            } else {
                self.bump(ps, TRIVIA_FLAG);
                if matches!(k, Amp | DoubleColon) {
                    self.parse_where(ps, |p, ps| p.parse_call(ps));
                } else {
                    self.parse_unary_prefix(ps, true);
                }
                let f = if k == DoubleColon { PREFIX_OP_FLAG } else { EMPTY_FLAGS };
                self.emit(mark, k, f);
            }
        } else {
            self.parse_atom(ps, true, has_unary_prefix);
        }
    }

    fn maybe_parsed_macro_name(&mut self, processing_macro_name: bool, last_identifier_orig_kind: K, mark: Pos) -> bool {
        if processing_macro_name {
            self.emit(mark, MacroName, EMPTY_FLAGS);
            self.maybe_parsed_special_macro(last_identifier_orig_kind);
        }
        false
    }

    fn maybe_parsed_special_macro(&mut self, last_identifier_orig_kind: K) {
        let is_special = last_identifier_orig_kind == VERSION;
        if is_special && self.s.version >= (1, 14) {
            let f = set_numeric_flags((self.s.version.1 * 10) as u16);
            self.s.bump_invisible(VERSION, f);
        }
    }

    fn parse_call_chain(&mut self, ps: St, mark: Pos, mut is_macrocall: bool) {
        if self.peek_behind().kind.is_number() && self.peek(ps, 1) == LParen {
            return;
        }
        let mut processing_macro_name = is_macrocall;
        let mut saw_misplaced_atsym = false;
        let mut misplaced_atsym_mark: Option<(Pos, Pos)> = Option::None;
        let mut macro_atname_range: Option<(Pos, Pos)> = Option::None;
        let mut maybe_strmac = true;
        let mut last_identifier_pos = self.s.peek_behind_pos(true, true);
        let mut last_identifier_orig_kind = self.s.peek_behind_at(last_identifier_pos).orig_kind;
        loop {
            let mut maybe_strmac_1 = false;
            let t = self.peek_token(ps, 1);
            let k = t.kind;
            if !is_macrocall && ps.space_sensitive && t.preceding_whitespace && matches!(k, LParen | LBracket | LBrace | DQuote | TripleDQuote | Backtick | TripleBacktick) {
                break;
            } else if is_macrocall && (t.preceding_whitespace || !matches!(k, LParen | LBracket | LBrace | Prime | Dot)) {
                self.maybe_parsed_macro_name(processing_macro_name, last_identifier_orig_kind, mark);
                let ps2 = ps.with_space_sensitive();
                let n_args = self.parse_space_separated_exprs(ps2, ps2.paren_content_byte_index == mark.byte);
                let is_doc_macro = last_identifier_orig_kind == Doc;
                if is_doc_macro && n_args == 1 {
                    let k2 = self.peek(ps2, 2);
                    if self.peek(ps2, 1) == NewlineWs && !is_closing_token(ps2, k2) && k2 != NewlineWs {
                        self.bump(ps2, EMPTY_FLAGS);
                        self.parse_eq(ps2);
                    }
                }
                self.emit(mark, Macrocall, EMPTY_FLAGS);
                break;
            } else if k == LParen {
                processing_macro_name = self.maybe_parsed_macro_name(processing_macro_name, last_identifier_orig_kind, mark);
                self.bump_disallowed_space(ps);
                self.bump(ps, TRIVIA_FLAG);
                let opts = self.parse_call_arglist(ps, RParen);
                if self.peek(ps, 1) == Do {
                    self.parse_do(ps);
                }
                let f = (if is_macrocall { PARENS_FLAG } else { EMPTY_FLAGS }) | opts.delim_flags;
                self.emit(mark, if is_macrocall { Macrocall } else { Call }, f);
                if is_macrocall {
                    is_macrocall = false;
                    macro_atname_range = Option::None;
                }
            } else if k == LBracket {
                processing_macro_name = self.maybe_parsed_macro_name(processing_macro_name, last_identifier_orig_kind, mark);
                let m = self.position();
                self.bump_disallowed_space(ps);
                self.bump(ps, TRIVIA_FLAG);
                let (ckind, cflags, dim) = self.parse_cat(St { end_symbol: true, ..ps }, RBracket, ps.end_symbol);
                if is_macrocall {
                    self.emit(m, ckind, cflags | set_numeric_flags(dim));
                    self.check_ncat_compat(m, ckind);
                    self.emit(mark, Macrocall, EMPTY_FLAGS);
                    is_macrocall = false;
                    macro_atname_range = Option::None;
                } else {
                    let outk = match ckind {
                        Vect => Ref,
                        Hcat => TypedHcat,
                        Vcat => TypedVcat,
                        Comprehension => TypedComprehension,
                        Ncat => TypedNcat,
                        _ => Error,
                    };
                    self.emit(mark, outk, cflags | set_numeric_flags(dim));
                    self.check_ncat_compat(mark, ckind);
                }
            } else if k == Dot {
                let k2 = self.peek(ps, 2);
                if k2.is_operator() && !k2.is_word_operator() && !matches!(k2, Colon | Dollar | Prime | Question) {
                    break;
                }
                self.bump_disallowed_space(ps);
                let emark = self.position();
                if let Some((a, b)) = macro_atname_range {
                    self.s.diag();
                    saw_misplaced_atsym = true;
                    self.s.reset_node(b, Some(Tombstone), Option::None);
                    self.s.reset_node(a, Some(Error), Option::None);
                }
                self.bump(ps, TRIVIA_FLAG);
                let k = self.peek(ps, 1);
                if k == LParen {
                    if is_macrocall {
                        processing_macro_name = self.maybe_parsed_macro_name(processing_macro_name, last_identifier_orig_kind, mark);
                        self.s.bump_invisible(Error, TRIVIA_FLAG);
                        self.s.diag();
                    }
                    self.bump_disallowed_space(ps);
                    self.bump(ps, TRIVIA_FLAG);
                    let opts = self.parse_call_arglist(ps, RParen);
                    self.emit(mark, Dotcall, opts.delim_flags);
                } else if k == Colon {
                    let m = self.position();
                    self.bump(ps, TRIVIA_FLAG);
                    self.bump_disallowed_space(ps);
                    self.parse_atom(ps, false, false);
                    self.emit(m, Quote, COLON_QUOTE);
                    self.emit(mark, Dot, EMPTY_FLAGS);
                } else if k == Dollar {
                    let m = self.position();
                    self.bump(ps, TRIVIA_FLAG);
                    self.parse_atom(ps, true, false);
                    if is_macrocall {
                        self.emit_err(m, Error, EMPTY_FLAGS);
                    } else {
                        self.emit(m, Dollar, EMPTY_FLAGS);
                    }
                    last_identifier_orig_kind = Dollar;
                    self.emit(mark, Dot, EMPTY_FLAGS);
                } else if k == At {
                    let m = self.position();
                    if is_macrocall {
                        self.bump_error(ps, TRIVIA_FLAG);
                    } else {
                        self.bump(ps, TRIVIA_FLAG);
                    }
                    self.parse_macro_name(ps);
                    last_identifier_pos = self.s.peek_behind_pos(true, true);
                    last_identifier_orig_kind = self.s.peek_behind_at(last_identifier_pos).orig_kind;
                    if !is_macrocall {
                        self.emit(m, MacroName, EMPTY_FLAGS);
                    }
                    macro_atname_range = Some((m, self.position()));
                    is_macrocall = true;
                    self.emit(mark, Dot, EMPTY_FLAGS);
                    self.maybe_parsed_special_macro(last_identifier_orig_kind);
                } else if k == Prime {
                    self.bump_remap(ps, EMPTY_FLAGS, Identifier);
                    self.emit_err(emark, Error, EMPTY_FLAGS);
                    self.emit(mark, Dotcall, POSTFIX_OP_FLAG);
                } else if k == LBracket || k == LBrace {
                    let close = if k == LBracket { RBracket } else { RBrace };
                    self.bump(ps, TRIVIA_FLAG);
                    self.parse_cat(St { end_symbol: true, ..ps }, close, ps.end_symbol);
                    self.emit_err(mark, Error, EMPTY_FLAGS);
                } else {
                    let mut macro_name_mark = NO_POSITION;
                    let mut aterror_mark = NO_POSITION;
                    if saw_misplaced_atsym {
                        if let Some((a, b)) = misplaced_atsym_mark {
                            self.s.reset_node(a, Some(Tombstone), Option::None);
                            self.s.reset_node(b, Some(Tombstone), Option::None);
                        }
                        macro_name_mark = self.position();
                        self.s.bump_invisible(Error, TRIVIA_FLAG);
                        aterror_mark = self.position();
                    }
                    self.parse_atom(ps, false, false);
                    if saw_misplaced_atsym {
                        self.emit(macro_name_mark, MacroName, EMPTY_FLAGS);
                        misplaced_atsym_mark = Some((aterror_mark, self.position()));
                    }
                    last_identifier_pos = self.s.peek_behind_pos(true, true);
                    last_identifier_orig_kind = self.s.peek_behind_at(last_identifier_pos).orig_kind;
                    maybe_strmac_1 = true;
                    self.emit(mark, Dot, EMPTY_FLAGS);
                }
            } else if is_prec_quote(&t) && !t.preceding_whitespace {
                self.bump_remap(ps, EMPTY_FLAGS, Identifier);
                self.emit(mark, Call, POSTFIX_OP_FLAG);
            } else if k == LBrace {
                processing_macro_name = self.maybe_parsed_macro_name(processing_macro_name, last_identifier_orig_kind, mark);
                let m = self.position();
                self.bump_disallowed_space(ps);
                self.bump(ps, TRIVIA_FLAG);
                let opts = self.parse_call_arglist(ps, RBrace);
                if is_macrocall {
                    self.emit(m, Braces, opts.delim_flags);
                    self.emit(mark, Macrocall, EMPTY_FLAGS);
                    self.min_supported_version((1, 6), mark);
                    is_macrocall = false;
                    macro_atname_range = Option::None;
                } else {
                    self.emit(mark, Curly, opts.delim_flags);
                }
            } else if matches!(k, DQuote | TripleDQuote | Backtick | TripleBacktick) && !t.preceding_whitespace && maybe_strmac && {
                let origk = last_identifier_orig_kind;
                origk == Identifier || origk.is_contextual_keyword() || origk.is_word_operator()
            } {
                let name_kind = if k.is_string_delim() { StrMacroName } else { CmdMacroName };
                self.s.reset_node(last_identifier_pos, Some(name_kind), Option::None);
                self.parse_string(ps, true);
                let t = self.peek_token(ps, 1);
                let k = t.kind;
                if !t.preceding_whitespace && is_string_macro_suffix(k) {
                    let suffix_kind = if k == Identifier || k.is_keyword() || k.is_word_operator() { String } else { k };
                    self.bump_remap(ps, EMPTY_FLAGS, suffix_kind);
                }
                self.emit(mark, Macrocall, EMPTY_FLAGS);
            } else {
                break;
            }
            maybe_strmac = maybe_strmac_1;
        }
    }

    fn parse_subtype_spec(&mut self, ps: St) {
        self.parse_comparison(ps, true);
    }

    fn parse_struct_field(&mut self, ps: St) {
        let mark = self.position();
        let const_field = self.peek(ps, 1) == Const;
        if const_field {
            self.bump(ps, TRIVIA_FLAG);
        }
        self.parse_eq(ps);
        if const_field {
            self.emit(mark, Const, EMPTY_FLAGS);
            self.min_supported_version((1, 8), mark);
        }
    }

    fn parse_resword(&mut self, ps0: St) {
        self.s.bump_trivia(true);
        let word = self.peek(ps0, 1);
        let v_1_14 = self.s.version >= (1, 14);
        let ps = if v_1_14 && matches!(word, Break | Continue | Return) {
            St { space_sensitive: false, where_enabled: true, for_generator: false, whitespace_newline: false, ..ps0 }
        } else {
            ps0.normal_context()
        };
        let mark = self.position();
        match word {
            Begin | Quote => {
                self.bump(ps, TRIVIA_FLAG);
                self.parse_block_inner(ps, |p, ps| p.parse_docstring(ps, |p, ps| p.parse_eq(ps)));
                self.bump_closing_token(ps, End);
                self.emit(mark, Block, EMPTY_FLAGS);
                if word == Quote {
                    self.emit(mark, Quote, EMPTY_FLAGS);
                }
            }
            While => {
                self.bump(ps, TRIVIA_FLAG);
                self.parse_cond(ps);
                self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
                self.bump_closing_token(ps, End);
                self.emit(mark, While, EMPTY_FLAGS);
            }
            For => {
                self.bump(ps, TRIVIA_FLAG);
                self.parse_iteration_specs(ps);
                self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
                self.bump_closing_token(ps, End);
                self.emit(mark, For, EMPTY_FLAGS);
            }
            Let => {
                self.bump(ps, TRIVIA_FLAG);
                let m = self.position();
                if !matches!(self.peek(ps, 1), NewlineWs | Semicolon) {
                    self.parse_comma_separated(ps, |p, ps| p.parse_eq_star(ps));
                }
                self.emit(m, Block, EMPTY_FLAGS);
                let k = self.peek(ps, 1);
                if matches!(k, NewlineWs | Semicolon) {
                    self.bump(ps, TRIVIA_FLAG);
                } else if k == End {
                } else {
                    self.recover(ps, is_closer_or_newline, TRIVIA_FLAG, Option::None);
                }
                self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
                self.bump_closing_token(ps, End);
                self.emit(mark, Let, EMPTY_FLAGS);
            }
            If => self.parse_if_elseif(ps, false, false),
            Global | Local => {
                self.bump(ps, TRIVIA_FLAG);
                let mut const_mark = Option::None;
                if self.peek(ps, 1) == Const {
                    const_mark = Some(self.position());
                    self.bump(ps, TRIVIA_FLAG);
                }
                let had_assignment = self.parse_global_local_const_vars(ps);
                if let Some(cm) = const_mark {
                    self.emit(cm, Const, EMPTY_FLAGS);
                    if !had_assignment {
                        self.emit_err(mark, Error, EMPTY_FLAGS);
                    }
                }
                self.emit(mark, word, EMPTY_FLAGS);
            }
            Const => {
                self.bump(ps, TRIVIA_FLAG);
                let mut scope_mark = Option::None;
                let scope_k = self.peek(ps, 1);
                if matches!(scope_k, Local | Global) {
                    scope_mark = Some(self.position());
                    self.bump(ps, TRIVIA_FLAG);
                }
                let had_assignment = self.parse_global_local_const_vars(ps);
                if let Some(sm) = scope_mark {
                    self.emit(sm, scope_k, EMPTY_FLAGS);
                }
                self.emit(mark, Const, EMPTY_FLAGS);
                if !had_assignment {
                    self.emit_err(mark, Error, EMPTY_FLAGS);
                }
            }
            Function | Macro => {
                self.bump(ps, TRIVIA_FLAG);
                self.bump_trivia();
                let has_body = self.parse_function_signature(ps, word == Function);
                if has_body {
                    self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
                    self.bump_closing_token(ps, End);
                    self.emit(mark, word, EMPTY_FLAGS);
                } else {
                    self.s.bump(TRIVIA_FLAG, true, None);
                    self.emit(mark, word, EMPTY_FLAGS);
                }
            }
            Abstract => {
                self.bump(ps, TRIVIA_FLAG);
                self.bump(ps, TRIVIA_FLAG);
                self.parse_subtype_spec(ps);
                self.bump_semicolon_trivia(ps);
                self.bump_closing_token(ps, End);
                self.emit(mark, Abstract, EMPTY_FLAGS);
            }
            Struct | Mutable => {
                let is_mut = word == Mutable;
                if is_mut {
                    self.bump(ps, TRIVIA_FLAG);
                }
                self.bump(ps, TRIVIA_FLAG);
                self.parse_subtype_spec(ps);
                self.parse_block(ps, |p, ps| p.parse_docstring(ps, |p, ps| p.parse_struct_field(ps)), Option::None);
                self.bump_closing_token(ps, End);
                self.emit(mark, Struct, if is_mut { MUTABLE_FLAG } else { EMPTY_FLAGS });
            }
            Primitive => {
                self.bump(ps, TRIVIA_FLAG);
                self.bump(ps, TRIVIA_FLAG);
                let ps2 = ps.with_space_sensitive();
                self.parse_subtype_spec(ps2);
                self.parse_cond(ps2);
                self.bump_semicolon_trivia(ps);
                self.bump_closing_token(ps, End);
                self.emit(mark, Primitive, EMPTY_FLAGS);
            }
            Typegroup => {
                self.bump(ps, TRIVIA_FLAG);
                self.parse_block(ps, |p, ps| p.parse_docstring(ps, |p, ps| p.parse_eq(ps)), Option::None);
                self.bump_closing_token(ps, End);
                self.emit(mark, Typegroup, EMPTY_FLAGS);
                self.min_supported_version((1, 14), mark);
            }
            Try => self.parse_try(ps),
            Return => {
                self.bump(ps, TRIVIA_FLAG);
                let k = self.peek(ps, 1);
                let stop = if v_1_14 { is_nd_resword_closer(ps, k) } else { k == NewlineWs || is_closing_token(ps, k) };
                if !stop {
                    self.parse_eq(ps);
                }
                self.emit(mark, Return, EMPTY_FLAGS);
            }
            Break | Continue => {
                self.bump(ps, TRIVIA_FLAG);
                let k = self.peek(ps, 1);
                if v_1_14 {
                    if is_nd_resword_closer(ps, k) {
                        self.emit(mark, word, EMPTY_FLAGS);
                    } else {
                        self.bump_trivia();
                        let emark = self.position();
                        self.parse_unary_prefix(ps, false);
                        let b = self.peek_behind();
                        if b.orig_kind == Identifier || b.orig_kind.is_contextual_keyword() || b.kind == Dollar || b.kind == Var {
                            if word == Break {
                                let t2 = self.peek_token(ps, 1);
                                if !is_nd_resword_closer(ps, t2.kind) {
                                    if !t2.preceding_whitespace {
                                        self.invisible_error(TRIVIA_FLAG);
                                    }
                                    self.parse_eq(ps);
                                }
                            }
                        } else {
                            self.emit_err(emark, Error, TRIVIA_FLAG);
                        }
                        self.emit(mark, word, EMPTY_FLAGS);
                        if !is_nd_resword_closer(ps, self.peek(ps, 1)) {
                            self.recover(ps, is_nd_resword_closer, TRIVIA_FLAG, Option::None);
                        }
                    }
                } else if matches!(k, NewlineWs | Semicolon | RParen | Colon | EndMarker) || (k == End && !ps.end_symbol) {
                    self.emit(mark, word, EMPTY_FLAGS);
                } else {
                    self.recover(ps, is_closer_or_newline, TRIVIA_FLAG, Option::None);
                    self.emit(mark, word, EMPTY_FLAGS);
                    if k == Identifier || k.is_contextual_keyword() || k == Dollar || k == Var {
                        self.min_supported_version((1, 14), mark);
                    }
                }
            }
            Module | Baremodule => {
                self.bump(ps, TRIVIA_FLAG);
                if self.peek(ps, 1).is_reserved_word() {
                    self.bump_error(ps, EMPTY_FLAGS);
                } else {
                    if self.s.version >= (1, 14) {
                        let f = set_numeric_flags((self.s.version.1 * 10) as u16);
                        self.s.bump_invisible(VERSION, f);
                    }
                    self.parse_unary_prefix(ps, false);
                }
                self.parse_block(ps, |p, ps| p.parse_public(ps), Option::None);
                self.bump_closing_token(ps, End);
                self.emit(mark, Module, if word == Baremodule { BARE_MODULE_FLAG } else { EMPTY_FLAGS });
            }
            Export | Public => {
                self.bump(ps, TRIVIA_FLAG);
                self.parse_comma_separated(ps, |p, ps| p.parse_import_atsym(ps, false));
                self.emit(mark, word, EMPTY_FLAGS);
            }
            Import | Using => self.parse_imports(ps),
            Do => {
                self.bump_error(ps, TRIVIA_FLAG);
            }
            _ => {}
        }
    }

    fn parse_if_elseif(&mut self, ps: St, is_elseif: bool, is_elseif_whitespace_err: bool) {
        let mark = self.position();
        let mut word = self.peek(ps, 1);
        if is_elseif_whitespace_err {
            word = Elseif;
        } else {
            self.bump(ps, TRIVIA_FLAG);
        }
        if matches!(self.peek(ps, 1), NewlineWs | End) {
            self.s.bump_trivia_error(EMPTY_FLAGS, true);
        } else {
            self.parse_cond(ps);
        }
        self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
        self.bump_trivia();
        let k = self.peek(ps, 1);
        if k == Elseif {
            self.parse_if_elseif(ps, true, false);
        } else if k == Else {
            let emark = self.position();
            self.bump(ps, TRIVIA_FLAG);
            if self.peek(ps, 1) == If {
                self.bump(ps, TRIVIA_FLAG);
                self.emit_err(emark, Error, TRIVIA_FLAG);
                self.parse_if_elseif(ps, true, true);
            } else {
                self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
            }
        }
        if !is_elseif {
            self.bump_closing_token(ps, End);
        }
        self.emit(mark, word, EMPTY_FLAGS);
    }

    fn parse_global_local_const_vars(&mut self, ps: St) -> bool {
        let mark = self.position();
        let n_commas = self.parse_comma(ps, false);
        let (isdot, isassign, t) = self.peek_dotted_op_token(ps);
        if t.kind.is_prec_assignment() || isassign {
            if n_commas >= 1 {
                self.emit(mark, Tuple, EMPTY_FLAGS);
            }
            self.parse_assignment_with_initial_ex(ps, mark, |p, ps| {
                p.parse_comma(ps, true);
            });
        }
        t.kind == Eq && !isdot
    }

    fn parse_function_signature(&mut self, ps: St, is_function: bool) -> bool {
        let mut is_anon_func = false;
        let mut needs_parse_call = true;
        let mark = self.position();
        if !is_function {
            self.parse_unary_prefix(ps, false);
            let kb = self.peek_behind().orig_kind;
            if self.is_initial_reserved_word(ps, kb) {
                self.emit_err(mark, Error, EMPTY_FLAGS);
            }
        } else if self.peek(ps, 1) != LParen {
            self.parse_unary_prefix(ps, false);
        } else {
            self.bump(ps, TRIVIA_FLAG);
            let is_empty_tuple = self.peek_nl(1, true) == RParen;
            let opts = self.parse_brackets(ps, RParen, true, false, &mut |p, had_commas, had_splat, num_semis, num_subexprs| {
                let parsed_call = p.was_eventually_call();
                let maybe_grouping_parens = !had_commas && !had_splat && num_semis == 0 && num_subexprs == 1;
                let next_token_pos = if p.peek_nl(1, false) == RParen { 2 } else { 3 };
                let token_after_paren = p.peek_nl(next_token_pos, false);
                let has_newline_after_paren = maybe_grouping_parens && token_after_paren == NewlineWs;
                let next_kind = p.peek_nl(2, maybe_grouping_parens && !has_newline_after_paren);
                let needs_call = matches!(next_kind, LParen | Dot);
                let anon = (!needs_call && !parsed_call) || had_commas;
                Opts { needs_parameters: anon, is_anon_func: anon, needs_parse_call: needs_call, maybe_grouping_parens, ..Default::default() }
            });
            is_anon_func = opts.is_anon_func;
            needs_parse_call = opts.needs_parse_call;
            if is_anon_func {
                let ambiguous_parens = opts.maybe_grouping_parens && matches!(self.peek_behind().kind, Macrocall | Dollar);
                self.emit(mark, Tuple, PARENS_FLAG | opts.delim_flags);
                if ambiguous_parens {
                    self.emit_err(mark, Error, EMPTY_FLAGS);
                }
            } else if is_empty_tuple {
                self.emit(mark, Tuple, PARENS_FLAG);
            } else {
                self.emit(mark, Parens, PARENS_FLAG);
            }
        }
        if is_function && !is_anon_func {
            let kb = self.peek_behind().orig_kind;
            if kb.is_reserved_word() {
                self.emit_err(mark, Error, EMPTY_FLAGS);
            }
        }
        if needs_parse_call {
            self.parse_call_chain(ps, mark, false);
            let sig_kind = self.peek_behind().kind;
            if matches!(sig_kind, Identifier | Var | Dollar) && self.peek_nl(1, true) == End {
                return false;
            } else if sig_kind == Macrocall {
                self.min_supported_version((1, 12), mark);
            } else if sig_kind != Call {
                self.emit_err(mark, Error, EMPTY_FLAGS);
            }
        }
        if is_function && self.peek(ps, 1) == DoubleColon {
            self.bump(ps, TRIVIA_FLAG);
            self.parse_call(ps);
            self.emit(mark, DoubleColon, INFIX_FLAG);
        }
        if self.peek(ps, 1) == Where {
            self.parse_where_chain(ps, mark);
        }
        true
    }

    fn parse_try(&mut self, ps: St) {
        let mark = self.position();
        self.bump(ps, TRIVIA_FLAG);
        self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
        let mut has_catch = false;
        let mut has_finally = false;
        self.bump_trivia();
        if self.peek(ps, 1) == Catch {
            has_catch = true;
            self.parse_catch(ps);
        }
        self.bump_trivia();
        if self.peek(ps, 1) == Else {
            let else_mark = self.position();
            self.bump(ps, TRIVIA_FLAG);
            self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
            if !has_catch {
                self.emit_err(else_mark, Error, EMPTY_FLAGS);
            }
            self.min_supported_version((1, 8), else_mark);
            self.emit(else_mark, Else, EMPTY_FLAGS);
        }
        self.bump_trivia();
        if self.peek(ps, 1) == Finally {
            let finally_mark = self.position();
            has_finally = true;
            self.bump(ps, TRIVIA_FLAG);
            self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
            self.emit(finally_mark, Finally, EMPTY_FLAGS);
        }
        self.bump_trivia();
        if !has_catch && self.peek(ps, 1) == Catch {
            self.parse_catch(ps);
            self.s.diag();
        }
        let missing_recovery = !has_catch && !has_finally;
        if missing_recovery {
            self.s.bump_invisible(Error, TRIVIA_FLAG);
        }
        self.bump_closing_token(ps, End);
        self.emit(mark, Try, EMPTY_FLAGS);
        if missing_recovery {
            self.s.diag();
        }
    }

    fn parse_catch(&mut self, ps: St) {
        let mark = self.position();
        self.bump(ps, TRIVIA_FLAG);
        let k = self.peek(ps, 1);
        if matches!(k, NewlineWs | Semicolon) || is_closing_token(ps, k) {
            self.s.bump_invisible(Placeholder, EMPTY_FLAGS);
        } else {
            let m = self.position();
            self.parse_eq_star(ps);
            if !matches!(self.peek_behind().kind, Identifier | Var | Dollar) {
                self.emit_err(m, Error, EMPTY_FLAGS);
            }
        }
        self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
        self.emit(mark, Catch, EMPTY_FLAGS);
    }

    fn parse_do(&mut self, ps0: St) {
        let mark = self.position();
        self.bump(ps0, TRIVIA_FLAG);
        let ps = ps0.normal_context();
        let m = self.position();
        if matches!(self.peek(ps, 1), NewlineWs | Semicolon) {
            self.bump(ps, TRIVIA_FLAG);
        } else {
            self.parse_comma_separated(ps, |p, ps| p.parse_range(ps));
        }
        self.emit(m, Tuple, EMPTY_FLAGS);
        self.parse_block(ps, |p, ps| p.parse_eq(ps), Option::None);
        self.bump_closing_token(ps, End);
        self.emit(mark, Do, EMPTY_FLAGS);
    }

    fn parse_macro_name(&mut self, ps: St) {
        self.bump_disallowed_space(ps);
        let mark = self.position();
        self.parse_atom(ps, false, false);
        let b = self.s.peek_behind(true, false);
        if b.kind == Parens {
            self.s.diag();
        } else if !(!b.kind.is_error() && (b.is_leaf || b.kind == Var)) {
            self.emit_err(mark, Error, EMPTY_FLAGS);
        }
    }

    fn parse_import_atsym(&mut self, ps: St, allow_quotes: bool) {
        self.bump_trivia();
        if self.peek(ps, 1) == At {
            let mark = self.position();
            self.bump(ps, TRIVIA_FLAG);
            self.parse_macro_name(ps);
            self.emit(mark, MacroName, EMPTY_FLAGS);
        } else {
            let mark = self.position();
            if allow_quotes && self.peek(ps, 1) == Colon && !is_closing_token(ps, self.peek(ps, 2)) {
                self.s.diag();
            }
            self.parse_unary_prefix(ps, false);
            let mut pos = self.position();
            let mut warn_parens = false;
            if self.s.peek_behind_at(pos).kind == Parens {
                pos = self.s.first_child_position(pos);
                warn_parens = true;
            }
            if allow_quotes && self.s.peek_behind_at(pos).kind == Quote {
                pos = self.s.first_child_position(pos);
                if self.s.peek_behind_at(pos).kind == Parens {
                    pos = self.s.first_child_position(pos);
                    warn_parens = true;
                }
            }
            let b = self.s.peek_behind_at(pos);
            if warn_parens && b.kind != DotsIdentifier {
                self.s.diag();
            }
            let ok = (b.is_leaf && (b.kind == Identifier || b.kind.is_operator())) || (!b.is_leaf && (matches!(b.kind, Dollar | Var) || b.kind == DotsIdentifier));
            if !ok {
                self.emit_err(mark, Error, EMPTY_FLAGS);
            }
        }
    }

    fn parse_imports(&mut self, ps: St) {
        let mark = self.position();
        let word = self.peek(ps, 1);
        self.bump(ps, TRIVIA_FLAG);
        let emark = self.position();
        let initial_as = self.parse_import(ps, word, false);
        let t = self.peek_token(ps, 1);
        let k = t.kind;
        let mut has_import_prefix = false;
        let mut has_comma = false;
        if k == Colon && !t.preceding_whitespace {
            self.bump(ps, TRIVIA_FLAG);
            has_import_prefix = true;
            if initial_as {
                self.emit_err(emark, Error, EMPTY_FLAGS);
            }
        } else if k == Comma {
            self.bump(ps, TRIVIA_FLAG);
            has_comma = true;
        }
        if has_import_prefix || has_comma {
            let hp = has_import_prefix;
            self.parse_comma_separated_import(ps, word, hp);
            if self.peek(ps, 1) == Colon {
                let emark = self.position();
                self.bump(ps, TRIVIA_FLAG);
                self.parse_comma_separated_import(ps, word, hp);
                self.emit_err(emark, Error, TRIVIA_FLAG);
            }
        }
        if has_import_prefix {
            self.emit(mark, Colon, EMPTY_FLAGS);
        }
        self.emit(mark, word, EMPTY_FLAGS);
    }

    fn parse_comma_separated_import(&mut self, ps: St, word: K, has_import_prefix: bool) -> usize {
        let mut n = 0;
        loop {
            self.parse_import(ps, word, has_import_prefix);
            n += 1;
            if self.peek(ps, 1) == Comma {
                self.bump(ps, TRIVIA_FLAG);
            } else {
                break;
            }
        }
        n
    }

    fn parse_import(&mut self, ps: St, word: K, has_import_prefix: bool) -> bool {
        let mark = self.position();
        self.parse_import_path(ps);
        if self.peek(ps, 1) == As {
            self.bump(ps, TRIVIA_FLAG);
            self.parse_import_atsym(ps, false);
            self.emit(mark, As, EMPTY_FLAGS);
            if word == Using && !has_import_prefix {
                self.emit_err(mark, Error, EMPTY_FLAGS);
            }
            self.min_supported_version((1, 6), mark);
            true
        } else {
            false
        }
    }

    fn parse_import_path(&mut self, ps: St) {
        let mark = self.position();
        self.bump_trivia();
        let mut first_dot = true;
        loop {
            let t = self.peek_token(ps, 1);
            let k = t.kind;
            if !first_dot && t.preceding_whitespace {
                self.s.diag();
            }
            if k == Dot {
                self.bump(ps, EMPTY_FLAGS);
            } else {
                break;
            }
            first_dot = false;
        }
        self.parse_import_atsym(ps, false);
        loop {
            let t = self.peek_token(ps, 1);
            let k = t.kind;
            if k == Dot {
                let next_tok = self.peek_token(ps, 2);
                if next_tok.kind.is_operator() {
                    if next_tok.kind == Dot && self.peek(ps, 3) == Dot {
                        self.bump_disallowed_space(ps);
                        self.bump(ps, TRIVIA_FLAG);
                        let dotmark = self.position();
                        self.bump(ps, TRIVIA_FLAG);
                        self.bump(ps, TRIVIA_FLAG);
                        self.emit(dotmark, DotsIdentifier, set_numeric_flags(2));
                        continue;
                    }
                    if t.preceding_whitespace {
                        self.s.diag();
                    }
                    self.bump_trivia();
                } else {
                    self.bump_disallowed_space(ps);
                }
                self.bump(ps, TRIVIA_FLAG);
                self.parse_import_atsym(ps, true);
            } else {
                break;
            }
        }
        self.emit(mark, Importpath, EMPTY_FLAGS);
    }

    fn parse_comma_separated(&mut self, ps: St, down: Down) -> usize {
        let mut n = 0;
        loop {
            down(self, ps);
            n += 1;
            if self.peek(ps, 1) == Comma {
                self.bump(ps, TRIVIA_FLAG);
            } else {
                break;
            }
        }
        n
    }

    fn peek_skip_newline_in_gen(&self, ps: St, n: usize) -> K {
        let mut k = self.peek(ps, n);
        if ps.for_generator && k == NewlineWs {
            k = self.peek(ps, n + 1);
        }
        k
    }

    fn parse_iteration_spec(&mut self, ps: St) {
        let mark = self.position();
        self.parse_pipe_lt(ps.with_space_sensitive());
        if self.peek_behind().orig_kind == Outer {
            if matches!(self.peek_skip_newline_in_gen(ps, 1), Eq | In | ElementOf) {
            } else {
                let p = self.position();
                self.s.reset_node(p, Some(Outer), Some(TRIVIA_FLAG));
                self.parse_pipe_lt(ps);
                self.emit(mark, Outer, EMPTY_FLAGS);
            }
        }
        if matches!(self.peek_skip_newline_in_gen(ps, 1), Eq | In | ElementOf) {
            self.bump(ps, TRIVIA_FLAG);
            self.parse_pipe_lt(ps);
        } else {
            self.recover(ps, |ps, k| matches!(k, Comma | NewlineWs) || is_closing_token(ps, k), EMPTY_FLAGS, Option::None);
        }
        self.emit(mark, In, EMPTY_FLAGS);
    }

    fn parse_iteration_specs(&mut self, ps: St) {
        let mark = self.position();
        self.parse_comma_separated(ps, |p, ps| p.parse_iteration_spec(ps));
        self.emit(mark, Iteration, EMPTY_FLAGS);
    }

    fn parse_space_separated_exprs(&mut self, ps0: St, macro_eats_newlines: bool) -> usize {
        let ps = ps0.with_space_sensitive();
        let mut n_sep = 0;
        loop {
            let k = self.peek(ps, 1);
            if is_closing_token(ps, k) || (ps.for_generator && k == For) {
                break;
            } else if k == NewlineWs {
                let k2 = self.peek_nl(1, true);
                if !macro_eats_newlines || is_closing_token(ps, k2) || k2 == For || (k2.is_operator() && k2 != Prime) {
                    break;
                }
                self.bump_trivia();
                continue;
            }
            self.parse_eq(ps);
            n_sep += 1;
        }
        n_sep
    }

    fn parse_call_arglist(&mut self, ps: St, closer: K) -> Opts {
        let ps = St { for_generator: true, ..ps };
        self.parse_brackets(ps, closer, false, false, &mut |_p, _, _, _, _| Opts { needs_parameters: true, ..Default::default() })
    }

    fn parse_vect(&mut self, ps: St, closer: K, prefix_trailing_comma: bool) -> (K, u16) {
        let opts = self.parse_brackets(ps, closer, true, false, &mut |_p, _, _, _, num_subexprs| Opts { needs_parameters: true, num_subexprs, ..Default::default() });
        let mut delim_flags = opts.delim_flags;
        if opts.num_subexprs == 0 && prefix_trailing_comma {
            delim_flags |= TRAILING_COMMA_FLAG;
        }
        (Vect, delim_flags)
    }

    fn parse_generator(&mut self, ps: St, mark: Pos) {
        loop {
            let t = self.peek_token(ps, 1);
            if t.kind != For {
                break;
            }
            if !t.preceding_whitespace {
                self.invisible_error(TRIVIA_FLAG);
            }
            self.bump(ps, TRIVIA_FLAG);
            let iter_mark = self.position();
            self.parse_iteration_specs(ps);
            if self.peek(ps, 1) == If {
                self.bump(ps, TRIVIA_FLAG);
                self.parse_cond(ps);
                self.emit(iter_mark, Filter, EMPTY_FLAGS);
            }
        }
        self.emit(mark, Generator, EMPTY_FLAGS);
    }

    fn parse_comprehension(&mut self, ps0: St, mark: Pos, closer: K) -> (K, u16) {
        let ps = St { whitespace_newline: true, space_sensitive: false, end_symbol: false, ..ps0 };
        self.parse_generator(ps, mark);
        self.bump_closing_token(ps, closer);
        (Comprehension, EMPTY_FLAGS)
    }

    fn parse_array(&mut self, ps0: St, mark: Pos, closer: K, end_is_symbol: bool) -> (K, u16) {
        let ps = St { end_symbol: end_is_symbol, ..ps0 };
        let mut array_order = 0u8; // 0 unknown, 1 row major, 2 column major
        let (mut dim, mut binding_power) = self.parse_array_separator(ps, &mut array_order);
        if binding_power == i64::MIN {
            self.bump_closing_token(ps, closer);
            return (Hcat, 0);
        }
        loop {
            let (next_dim, next_bp) = self.parse_array_inner(ps, binding_power, &mut array_order);
            if next_bp == i64::MIN {
                break;
            }
            if binding_power == 0 {
                self.emit(mark, Row, EMPTY_FLAGS);
            } else {
                self.emit(mark, Nrow, set_numeric_flags(dim as u16));
            }
            dim = next_dim;
            binding_power = next_bp;
        }
        self.bump_closing_token(ps, closer);
        if binding_power == -1 {
            (Vcat, 0)
        } else if binding_power == 0 {
            (Hcat, 0)
        } else {
            (Ncat, dim as u16)
        }
    }

    fn parse_array_inner(&mut self, ps: St, binding_power: i64, array_order: &mut u8) -> (i64, i64) {
        let mut mark = NO_POSITION;
        let mut dim: i64 = -1;
        let mut bp = binding_power;
        loop {
            if bp < binding_power {
                return (dim, bp);
            }
            if is_closing_token(ps, self.peek(ps, 1)) {
                return (i64::MIN, i64::MIN);
            }
            let (next_dim, next_bp);
            if bp == binding_power {
                mark = self.position();
                self.parse_eq_star(ps);
                (next_dim, next_bp) = self.parse_array_separator(ps, array_order);
            } else {
                (next_dim, next_bp) = self.parse_array_inner(ps, bp, array_order);
                if bp == 0 {
                    self.emit(mark, Row, EMPTY_FLAGS);
                } else {
                    self.emit(mark, Nrow, set_numeric_flags(dim as u16));
                }
            }
            dim = next_dim;
            bp = next_bp;
        }
    }

    fn parse_array_separator(&mut self, ps: St, array_order: &mut u8) -> (i64, i64) {
        let mark = self.position();
        let t = self.s.peek_token(1, true);
        if t.kind == Semicolon {
            self.bump_trivia();
            let mut n_semis = 1;
            loop {
                self.bump(ps, TRIVIA_FLAG);
                let t = self.peek_token(ps, 1);
                if t.kind != Semicolon {
                    break;
                }
                if t.preceding_whitespace {
                    self.bump_disallowed_space(ps);
                }
                n_semis += 1;
            }
            let had_newline = self.peek(ps, 1) == NewlineWs;
            self.bump_trivia();
            if n_semis == 2 {
                if *array_order == 1 {
                    if had_newline {
                        return (2, 0);
                    } else {
                        self.emit_err(mark, Error, TRIVIA_FLAG);
                    }
                } else {
                    *array_order = 2;
                }
            }
            return (n_semis, -n_semis);
        }
        let t = self.peek_token(ps, 1);
        let k = t.kind;
        if k == NewlineWs {
            self.bump_trivia();
            if self.peek(ps, 1) == RBracket {
                (i64::MIN, i64::MIN)
            } else {
                (1, -1)
            }
        } else if k == Comma {
            self.bump_error(ps, TRIVIA_FLAG);
            (1, -1)
        } else if t.preceding_whitespace && !is_closing_token(ps, k) {
            if *array_order == 2 {
                self.s.bump_trivia_error(TRIVIA_FLAG, true);
            } else {
                *array_order = 1;
            }
            (2, 0)
        } else {
            (i64::MIN, i64::MIN)
        }
    }

    fn parse_cat(&mut self, ps0: St, closer: K, end_is_symbol: bool) -> (K, u16, u16) {
        let ps = St { range_colon_enabled: true, space_sensitive: true, where_enabled: true, whitespace_newline: false, for_generator: true, ..ps0 };
        let k = self.peek_nl(1, true);
        let mark = self.position();
        if k == closer {
            let (ck, cf) = self.parse_vect(ps, closer, false);
            return (ck, cf, 0);
        } else if k == Semicolon {
            self.bump_trivia();
            let mut order = 0u8;
            let (dim, _) = self.parse_array_separator(ps, &mut order);
            self.min_supported_version((1, 8), mark);
            self.bump_closing_token(ps, closer);
            return (Ncat, EMPTY_FLAGS, dim as u16);
        }
        self.parse_eq_star(ps);
        let k = self.peek_nl(1, true);
        if k == Comma || (is_closing_token(ps, k) && k != Semicolon) {
            let prefix_trailing_comma = k == Comma;
            if prefix_trailing_comma {
                self.s.bump(TRIVIA_FLAG, true, None);
            }
            let (ck, cf) = self.parse_vect(ps, closer, prefix_trailing_comma);
            (ck, cf, 0)
        } else if k == For {
            let (ck, cf) = self.parse_comprehension(ps, mark, closer);
            (ck, cf, 0)
        } else {
            let (ck, dim) = self.parse_array(ps, mark, closer, end_is_symbol);
            (ck, EMPTY_FLAGS, dim)
        }
    }

    fn check_ncat_compat(&mut self, mark: Pos, k: K) {
        if k == Ncat {
            self.min_supported_version((1, 7), mark);
        }
    }

    fn parse_paren(&mut self, ps0: St, check_identifiers: bool, has_unary_prefix: bool) {
        let ps = St { range_colon_enabled: true, space_sensitive: false, where_enabled: true, whitespace_newline: true, ..ps0 };
        let mark = self.position();
        self.bump(ps, TRIVIA_FLAG);
        let (_isdot, isassign, tok) = self.peek_dotted_op_token(ps);
        let k = tok.kind;
        if k == RParen {
            self.bump(ps, TRIVIA_FLAG);
            self.emit(mark, Tuple, PARENS_FLAG);
        } else if k.is_syntactic_operator() || isassign {
            self.parse_atom(ps, check_identifiers, false);
            self.bump_closing_token(ps, RParen);
            self.emit(mark, Parens, EMPTY_FLAGS);
        } else if !check_identifiers && k == DoubleColon && self.peek_nl(2, true) == RParen {
            self.bump(ps, EMPTY_FLAGS);
            self.s.bump(TRIVIA_FLAG, true, None);
            self.emit(mark, Parens, EMPTY_FLAGS);
        } else {
            let initial_semi = self.peek(ps, 1) == Semicolon;
            let opts = self.parse_brackets(ps, RParen, true, true, &mut |p, had_commas, had_splat, num_semis, num_subexprs| {
                let is_tuple = had_commas
                    || (had_splat && num_semis >= 1)
                    || (initial_semi && (num_semis == 1 || num_subexprs > 0))
                    || (p.peek(ps, 2) == Arrow && (p.peek_behind().kind != Where && !has_unary_prefix));
                Opts { needs_parameters: is_tuple, is_tuple, is_block: num_semis > 0, ..Default::default() }
            });
            if opts.is_tuple {
                self.emit(mark, Tuple, PARENS_FLAG | opts.delim_flags);
            } else if opts.is_block {
                self.emit(mark, Block, PARENS_FLAG);
            } else {
                self.emit(mark, Parens, EMPTY_FLAGS);
            }
        }
    }

    fn parse_brackets(
        &mut self,
        ps0: St,
        closing_kind: K,
        generator_is_last: bool,
        bare_parens: bool,
        after_parse: &mut dyn FnMut(&mut P, bool, bool, usize, usize) -> Opts,
    ) -> Opts {
        let ps = St { range_colon_enabled: true, space_sensitive: false, where_enabled: true, whitespace_newline: true, ..ps0 };
        let mut params_positions = Vec::new();
        let mut num_subexprs = 0;
        let mut num_semis = 0;
        let mut had_commas = false;
        let mut had_splat = false;
        let mut param_start: Option<Pos> = Option::None;
        let mut trailing_comma = false;
        loop {
            let k = self.peek(ps, 1);
            if k == closing_kind {
                break;
            } else if k == Semicolon {
                if let Some(ps_) = param_start {
                    params_positions.push(self.emit(ps_, Tombstone, EMPTY_FLAGS));
                }
                num_semis += 1;
                param_start = Some(self.position());
                self.bump(ps, TRIVIA_FLAG);
                self.bump_trivia();
            } else if is_closing_token(ps, k) {
                trailing_comma = false;
                break;
            } else {
                let mark = self.position();
                let inner = if !(bare_parens && num_subexprs == 0 && num_semis == 0 && self.s.version >= (1, 14)) {
                    ps
                } else {
                    let (_, first, _) = self.s.peek_full_token(1, ps.whitespace_newline);
                    St { paren_content_byte_index: first, ..ps }
                };
                self.parse_eq_star(inner);
                trailing_comma = false;
                num_subexprs += 1;
                if num_subexprs == 1 {
                    had_splat = self.peek_behind().kind == Splat;
                }
                let mut k = self.peek_nl(1, true);
                if k == For {
                    self.parse_generator(ps, mark);
                    if generator_is_last {
                        break;
                    }
                    k = self.peek_nl(1, true);
                }
                if k == Comma {
                    had_commas = true;
                    self.bump(ps, TRIVIA_FLAG);
                    trailing_comma = true;
                } else if k == Semicolon || k == closing_kind {
                    continue;
                } else {
                    break;
                }
            }
        }
        if let Some(ps_) = param_start {
            if self.position() != ps_ {
                params_positions.push(self.emit(ps_, Tombstone, EMPTY_FLAGS));
            }
        }
        let mut opts = after_parse(self, had_commas, had_splat, num_semis, num_subexprs);
        if opts.needs_parameters {
            for pos in params_positions {
                self.s.reset_node(pos, Some(Parameters), Option::None);
            }
        }
        self.bump_closing_token(ps, closing_kind);
        opts.delim_flags = if trailing_comma { TRAILING_COMMA_FLAG } else { EMPTY_FLAGS };
        opts
    }

    fn parse_string(&mut self, ps: St, raw: bool) {
        let mark = self.position();
        let delim_k = self.peek(ps, 1);
        let triplestr = matches!(delim_k, TripleDQuote | TripleBacktick);
        let string_chunk_kind = if matches!(delim_k, DQuote | TripleDQuote) { String } else { CmdString };
        let mut indent_ref_i: usize = 0;
        let mut indent_ref_len: usize = usize::MAX;
        let mut indent_chunks = Vec::new();
        let chunk_flags = if raw { RAW_STRING_FLAG } else { EMPTY_FLAGS };
        self.bump(ps, TRIVIA_FLAG);
        let mut first_chunk = true;
        let mut n_nontrivia_chunks: i64 = 0;
        let mut prev_chunk_newline = false;
        loop {
            let (t, first, next) = self.s.peek_full_token(1, ps.whitespace_newline);
            let k = t.kind;
            let span = next - first;
            if k == Dollar {
                if raw {
                    break;
                }
                if prev_chunk_newline {
                    indent_ref_i = first + 1;
                    indent_ref_len = 0;
                }
                self.bump(ps, TRIVIA_FLAG);
                let k = self.peek(ps, 1);
                if k == LParen {
                    let m = self.position();
                    self.bump(ps, TRIVIA_FLAG);
                    let opts = self.parse_brackets(ps, RParen, true, false, &mut |_p, had_commas, _hs, num_semis, num_subexprs| Opts {
                        needs_parameters: false,
                        simple_interp: !had_commas && num_semis == 0 && num_subexprs == 1,
                        ..Default::default()
                    });
                    if !opts.simple_interp || self.s.peek_behind(true, false).kind == Generator {
                        self.emit_err(m, Error, EMPTY_FLAGS);
                    }
                    self.emit(m, Parens, EMPTY_FLAGS);
                } else if k == Var {
                    self.bump_remap(ps, EMPTY_FLAGS, Identifier);
                } else if k == Identifier || k.is_keyword() || k.is_word_operator() {
                    self.parse_atom(ps, true, false);
                } else {
                    self.invisible_error(EMPTY_FLAGS);
                }
                first_chunk = false;
                n_nontrivia_chunks += 1;
                prev_chunk_newline = false;
            } else if k == string_chunk_kind {
                let buf = self.s.textbuf();
                let is_single_newline = span <= 2 && {
                    let b = buf[next - 1];
                    (span == 1 && (b == b'\n' || b == b'\r')) || (span == 2 && buf[first] == b'\r' && b == b'\n')
                };
                if triplestr && first_chunk && is_single_newline {
                    self.bump(ps, TRIVIA_FLAG);
                    first_chunk = false;
                    prev_chunk_newline = true;
                } else {
                    if triplestr {
                        let b0 = buf[first];
                        if prev_chunk_newline && b0 != b'\n' && b0 != b'\r' {
                            if indent_ref_i == 0 {
                                // Leading spaces/tabs of the chunk (indent_ref_i is 1-based).
                                let mut i = first;
                                while i < next && (buf[i] == b' ' || buf[i] == b'\t') {
                                    i += 1;
                                }
                                indent_ref_i = first + 1;
                                indent_ref_len = i - first;
                            } else {
                                let mut j = 0;
                                while j < span && j < indent_ref_len {
                                    if buf[j + first] != buf[j + indent_ref_i - 1] {
                                        break;
                                    }
                                    j += 1;
                                }
                                indent_ref_len = indent_ref_len.min(j);
                            }
                            indent_chunks.push(self.s.bump_invisible(Tombstone, EMPTY_FLAGS));
                        }
                        let buf = self.s.textbuf();
                        let b = buf[next - 1];
                        prev_chunk_newline = b == b'\n' || b == b'\r';
                    }
                    self.bump(ps, chunk_flags);
                    first_chunk = false;
                    n_nontrivia_chunks += 1;
                }
            } else if matches!(k, ErrorInvalidInterpolationTerminator | ErrorBidiFormatting | ErrorInvalidUTF8) {
                self.bump(ps, EMPTY_FLAGS);
                n_nontrivia_chunks += 1;
            } else {
                break;
            }
        }
        let had_end_delim = self.peek(ps, 1) == delim_k;
        if triplestr && prev_chunk_newline && had_end_delim {
            indent_ref_len = 0;
        }
        if triplestr && indent_ref_len > 0 && indent_ref_len != usize::MAX {
            for pos in indent_chunks {
                self.s.reset_node(pos, Some(Whitespace), Some(TRIVIA_FLAG));
                let rhs_empty = self.s.steal_token_bytes(pos, indent_ref_len);
                if rhs_empty {
                    n_nontrivia_chunks -= 1;
                }
            }
        }
        if had_end_delim {
            if n_nontrivia_chunks == 0 {
                self.s.bump_invisible(string_chunk_kind, chunk_flags);
            }
            self.bump(ps, TRIVIA_FLAG);
        } else {
            self.invisible_error(TRIVIA_FLAG);
        }
        let string_kind = if matches!(delim_k, DQuote | TripleDQuote) { StringN } else { Cmdstring };
        let str_flags = (if triplestr { TRIPLE_STRING_FLAG } else { EMPTY_FLAGS }) | (if raw { RAW_STRING_FLAG } else { EMPTY_FLAGS });
        self.emit(mark, string_kind, str_flags);
    }

    fn emit_braces(&mut self, mark: Pos, ckind: K, cflags: u16, dim: u16) {
        if ckind == Hcat {
            self.emit(mark, Row, cflags & !TRAILING_COMMA_FLAG);
        } else if ckind == Ncat {
            self.emit(mark, Nrow, set_numeric_flags(dim));
        }
        self.check_ncat_compat(mark, ckind);
        let outk = if matches!(ckind, Vect | Comprehension) { Braces } else { Bracescat };
        let delim_flags = if outk == Braces { cflags & TRAILING_COMMA_FLAG } else { EMPTY_FLAGS };
        self.emit(mark, outk, delim_flags);
    }

    fn parse_atom(&mut self, ps: St, check_identifiers: bool, has_unary_prefix: bool) {
        self.bump_trivia();
        let mark = self.position();
        let (leading_dot, leading_isassign, leading_tok) = self.peek_dotted_op_token(ps);
        let leading_kind = leading_tok.kind;
        let is_op_branch = |p: &mut P, ps: St| {
            let is_compound_assignment = !leading_kind.is_prec_assignment() && leading_isassign;
            let remap = if leading_kind.is_syntactic_operator() { leading_kind } else { Identifier };
            p.bump_dotted(ps, leading_dot, leading_tok, EMPTY_FLAGS, !is_compound_assignment, remap);
            if is_compound_assignment {
                p.bump(ps, TRIVIA_FLAG);
                p.emit(mark, if leading_dot { DotOpEq } else { OpEq }, EMPTY_FLAGS);
                if check_identifiers {
                    p.emit_err(mark, Error, EMPTY_FLAGS);
                }
                return;
            }
            if check_identifiers && !(is_valid_identifier(leading_kind) || (leading_dot && leading_kind == Dot)) {
                p.emit_err(mark, Error, EMPTY_FLAGS);
            }
        };
        if leading_dot {
            if leading_kind.is_operator() {
                return is_op_branch(self, ps);
            }
            self.bump_remap(ps, EMPTY_FLAGS, Identifier);
            if check_identifiers {
                self.emit_err(mark, Error, EMPTY_FLAGS);
            }
        } else if leading_tok.kind == Dot && self.peek(ps, 2) == Dot && self.peek(ps, 3) == Dot {
            self.bump(ps, TRIVIA_FLAG);
            self.bump(ps, TRIVIA_FLAG);
            self.bump(ps, TRIVIA_FLAG);
            self.emit(mark, DotsIdentifier, set_numeric_flags(3));
            if check_identifiers {
                self.emit_err(mark, Error, EMPTY_FLAGS);
            }
        } else if leading_kind.is_error() {
            self.bump(ps, EMPTY_FLAGS);
        } else if leading_kind == Prime {
            self.bump(ps, TRIVIA_FLAG);
            let k = self.peek(ps, 1);
            if k == Prime {
                self.invisible_error(EMPTY_FLAGS);
                self.bump(ps, TRIVIA_FLAG);
            } else if k == EndMarker {
                self.invisible_error(EMPTY_FLAGS);
            } else {
                if k == Char || k.is_error() {
                    self.bump(ps, EMPTY_FLAGS);
                } else {
                    self.bump_remap(ps, EMPTY_FLAGS, Char);
                }
                if self.peek(ps, 1) == Prime {
                    self.bump(ps, TRIVIA_FLAG);
                } else {
                    self.invisible_error(TRIVIA_FLAG);
                }
            }
            self.emit(mark, CharN, EMPTY_FLAGS);
        } else if leading_kind == Char {
            self.bump_remap(ps, EMPTY_FLAGS, Identifier);
        } else if leading_kind == Colon {
            let t = self.peek_token(ps, 2);
            let k = t.kind;
            if is_closing_token(ps, k) && (!k.is_keyword() || t.preceding_whitespace) {
                self.bump(ps, EMPTY_FLAGS);
                return;
            }
            self.bump(ps, TRIVIA_FLAG);
            if t.preceding_whitespace {
                self.s.bump_trivia_error(TRIVIA_FLAG, true);
            }
            self.parse_atom(St { end_symbol: false, ..ps }, false, false);
            self.emit(mark, Quote, COLON_QUOTE);
        } else if check_identifiers && leading_kind == Eq && self.peek_token(ps, 1).kind == Eq && !leading_dot {
            self.bump_error(ps, EMPTY_FLAGS);
        } else if leading_kind == Identifier {
            self.bump(ps, EMPTY_FLAGS);
        } else if leading_kind.is_word_operator() {
            self.bump_remap(ps, EMPTY_FLAGS, Identifier);
        } else if leading_kind.is_operator() {
            is_op_branch(self, ps);
        } else if leading_kind.is_keyword() {
            let t2 = self.peek_token(ps, 2);
            if leading_kind == Var && t2.kind == DQuote && !t2.preceding_whitespace {
                self.bump(ps, TRIVIA_FLAG);
                self.bump(ps, TRIVIA_FLAG);
                if self.peek(ps, 1) == String {
                    self.bump_remap(ps, RAW_STRING_FLAG, Identifier);
                } else {
                    self.s.bump_invisible(Identifier, RAW_STRING_FLAG);
                }
                if self.peek(ps, 1) == DQuote {
                    self.bump(ps, TRIVIA_FLAG);
                } else {
                    self.invisible_error(TRIVIA_FLAG);
                }
                let t = self.peek_token(ps, 1);
                let k = t.kind;
                if t.preceding_whitespace || k.is_operator() || matches!(k, LParen | RParen | LBracket | RBracket | LBrace | RBrace | Comma | Semicolon | At | EndMarker) {
                } else if is_string_macro_suffix(k) {
                    self.bump_error(ps, TRIVIA_FLAG);
                } else if matches!(k, Backtick | DQuote | TripleDQuote | TripleBacktick) {
                    self.invisible_error(TRIVIA_FLAG);
                }
                self.emit(mark, Var, EMPTY_FLAGS);
            } else if check_identifiers && is_closing_token(ps, leading_kind) {
                self.bump_error(ps, EMPTY_FLAGS);
            } else {
                self.bump_remap(ps, EMPTY_FLAGS, Identifier);
            }
        } else if leading_kind == LParen {
            self.parse_paren(ps, check_identifiers, has_unary_prefix);
        } else if leading_kind == LBracket {
            self.bump(ps, TRIVIA_FLAG);
            let (ckind, cflags, dim) = self.parse_cat(ps, RBracket, ps.end_symbol);
            self.emit(mark, ckind, cflags | set_numeric_flags(dim));
            self.check_ncat_compat(mark, ckind);
        } else if leading_kind == LBrace {
            self.bump(ps, TRIVIA_FLAG);
            let (ckind, cflags, dim) = self.parse_cat(ps, RBrace, ps.end_symbol);
            self.emit_braces(mark, ckind, cflags, dim);
        } else if leading_kind == At {
            self.bump(ps, TRIVIA_FLAG);
            self.parse_macro_name(ps);
            self.parse_call_chain(ps, mark, true);
        } else if leading_kind.is_string_delim() {
            self.parse_string(ps, false);
        } else if matches!(leading_kind, Backtick | TripleBacktick) {
            self.parse_string(ps, true);
        } else if leading_kind.is_literal() {
            self.bump(ps, EMPTY_FLAGS);
        } else if is_closing_token(ps, leading_kind) {
            self.s.diag();
            self.s.bump_invisible(Error, EMPTY_FLAGS);
        } else {
            self.bump_error(ps, EMPTY_FLAGS);
        }
    }
}

fn is_closing_token(ps: St, k: K) -> bool {
    matches!(k, Else | Elseif | Catch | Finally | Comma | RParen | RBracket | RBrace | Semicolon | EndMarker) || (k == End && !ps.end_symbol)
}

fn is_block_continuation_keyword(ps: St, k: K) -> bool {
    k.is_block_continuation_keyword() && !(ps.end_symbol && k == End)
}

fn is_closer_or_newline(ps: St, k: K) -> bool {
    is_closing_token(ps, k) || k == NewlineWs
}

fn is_nd_resword_closer(ps: St, k: K) -> bool {
    is_closer_or_newline(ps, k) || (k == Colon && !ps.range_colon_enabled)
}

/// Parse a whole file: the green output (postorder) and the diagnostic count.
pub fn parse_all(text: &str) -> (Vec<GreenNode>, usize) {
    let mut p = P::new(text);
    p.parse_toplevel(St::new());
    (p.s.output, p.s.diagnostics)
}

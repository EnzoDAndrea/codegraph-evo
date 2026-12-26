// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// port of JuliaSyntax's
// ParseStream (core/parse_stream.jl, julia/julia_parse_stream.jl). The output is the
// same flat postorder list of green nodes (terminals carry their original kind,
// non-terminals the number of descendants), which the oracle compares node by node.

use super::kinds::*;
use super::tokenize::Lexer;

#[derive(Debug, Clone, Copy)]
pub struct SyntaxToken {
    pub kind: K,
    /// Numeric flags hold the operator precedence (K"Operator" and compound assignment).
    pub flags: u16,
    pub orig_kind: K,
    pub preceding_whitespace: bool,
    /// 0-based byte after the token.
    pub next_byte: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GreenNode {
    pub kind: K,
    pub flags: u16,
    pub byte_span: usize,
    /// Terminals: the original token kind; non-terminals: `None`.
    pub orig_kind: K,
    /// Non-terminals: number of descendants.
    pub node_span: usize,
    pub terminal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    /// 0-based next byte.
    pub byte: usize,
    /// Number of output nodes (Julia's 1-based index of the last node).
    pub node: usize,
}

pub const NO_POSITION: Pos = Pos { byte: usize::MAX, node: 0 };

#[derive(Debug, Clone, Copy)]
pub struct Behind {
    pub kind: K,
    pub flags: u16,
    pub orig_kind: K,
    pub is_leaf: bool,
}

pub struct ParseStream<'a> {
    pub text: &'a str,
    lookahead: Vec<SyntaxToken>,
    lookahead_index: usize,
    pub output: Vec<GreenNode>,
    pub next_byte: usize,
    pub diagnostics: usize,
    pub version: (u32, u32),
}

impl<'a> ParseStream<'a> {
    pub fn new(text: &'a str, version: (u32, u32)) -> Self {
        let mut lexer = Lexer::new(text, 0);
        let mut lookahead = Vec::new();
        let mut had_whitespace = false;
        loop {
            let raw = lexer.next_token();
            let k = raw.kind;
            let was_whitespace = k.is_whitespace();
            had_whitespace |= was_whitespace;
            let mut f = EMPTY_FLAGS;
            if (k == Operator || raw.prec == prec::COMPOUND_ASSIGN) && raw.prec != prec::NONE {
                f |= set_numeric_flags(raw.prec as u16);
            }
            lookahead.push(SyntaxToken { kind: k, flags: f, orig_kind: k, preceding_whitespace: had_whitespace, next_byte: raw.end });
            if k == EndMarker {
                break;
            }
            if !was_whitespace {
                had_whitespace = false;
            }
        }
        let sentinel = GreenNode { kind: Tombstone, flags: EMPTY_FLAGS, byte_span: 0, orig_kind: Tombstone, node_span: 0, terminal: true };
        ParseStream { text, lookahead, lookahead_index: 0, output: vec![sentinel], next_byte: 0, diagnostics: 0, version }
    }

    pub fn diag(&mut self) {
        self.diagnostics += 1;
    }

    fn lookahead_index(&self, mut n: usize, skip_newlines: bool) -> usize {
        let mut i = self.lookahead_index;
        loop {
            if i >= self.lookahead.len() {
                return self.lookahead.len() - 1;
            }
            let k = self.lookahead[i].kind;
            if !((k == Whitespace || k == Comment) || (k == NewlineWs && skip_newlines)) {
                if n == 1 {
                    return i;
                }
                n -= 1;
            }
            i += 1;
        }
    }

    pub fn peek(&self, n: usize, skip_newlines: bool) -> K {
        self.peek_token(n, skip_newlines).kind
    }

    pub fn peek_token(&self, n: usize, skip_newlines: bool) -> SyntaxToken {
        self.lookahead[self.lookahead_index(n, skip_newlines)]
    }

    /// The raw next token, without skipping whitespace.
    pub fn peek_raw(&self) -> SyntaxToken {
        self.lookahead[self.lookahead_index.min(self.lookahead.len() - 1)]
    }

    fn token_first_byte(&self, i: usize) -> usize {
        if i == self.lookahead_index {
            self.next_byte
        } else {
            self.lookahead[i - 1].next_byte
        }
    }

    /// (first byte, last byte exclusive) of the n-th next token.
    pub fn peek_full_token(&self, n: usize, skip_newlines: bool) -> (SyntaxToken, usize, usize) {
        let i = self.lookahead_index(n, skip_newlines);
        let t = self.lookahead[i];
        (t, self.token_first_byte(i), t.next_byte)
    }

    pub fn peek_behind_at(&self, pos: Pos) -> Behind {
        if pos.node > 0 && pos.node <= self.output.len() {
            let node = self.output[pos.node - 1];
            if node.terminal {
                Behind { kind: node.kind, flags: node.flags, orig_kind: node.orig_kind, is_leaf: true }
            } else {
                Behind { kind: node.kind, flags: node.flags, orig_kind: None, is_leaf: false }
            }
        } else {
            Behind { kind: None, flags: EMPTY_FLAGS, orig_kind: None, is_leaf: true }
        }
    }

    pub fn peek_behind_pos(&self, skip_trivia: bool, skip_parens: bool) -> Pos {
        let mut node_idx = self.output.len();
        let mut byte_idx = self.next_byte;
        if skip_parens {
            while node_idx > 0 {
                let node = self.output[node_idx - 1];
                if !node.terminal && node.kind == Parens {
                    node_idx -= 1;
                } else {
                    break;
                }
            }
        }
        while node_idx > 0 {
            let node = self.output[node_idx - 1];
            if node.kind == Tombstone || (skip_trivia && node.flags & TRIVIA_FLAG != 0) {
                byte_idx -= node.byte_span;
                if !node.terminal {
                    node_idx -= 1 + node.node_span;
                } else {
                    node_idx -= 1;
                }
            } else {
                break;
            }
        }
        Pos { byte: byte_idx, node: node_idx }
    }

    pub fn peek_behind(&self, skip_trivia: bool, skip_parens: bool) -> Behind {
        self.peek_behind_at(self.peek_behind_pos(skip_trivia, skip_parens))
    }

    /// Children of the non-terminal at `pos`, in reverse order: (end byte exclusive,
    /// node index, node).
    fn reverse_children(&self, pos: Pos) -> Vec<(usize, usize, GreenNode)> {
        let parent = self.output[pos.node - 1];
        let mut out = Vec::new();
        let stop = pos.node - 1 - parent.node_span;
        let mut j = pos.node - 1; // 1-based index of the last child
        let mut end = pos.byte;
        while j > stop {
            let child = self.output[j - 1];
            out.push((end, j, child));
            end -= child.byte_span;
            j -= if child.terminal { 1 } else { 1 + child.node_span };
        }
        out
    }

    pub fn first_child_position(&self, pos: Pos) -> Pos {
        let mut candidate = Option::None;
        for (end, idx, child) in self.reverse_children(pos) {
            if child.flags & TRIVIA_FLAG != 0 {
                continue;
            }
            candidate = Some((end, idx));
        }
        if let Some((end, idx)) = candidate {
            return Pos { byte: end, node: idx };
        }
        let parent = self.output[pos.node - 1];
        let mut byte_end = pos.byte;
        let mut i = pos.node - 1;
        while i >= pos.node - parent.node_span && i >= 1 {
            let node = self.output[i - 1];
            if node.terminal {
                if node.flags & TRIVIA_FLAG == 0 {
                    return Pos { byte: byte_end, node: i };
                }
                byte_end -= node.byte_span;
            }
            i -= 1;
        }
        Pos { byte: 0, node: 0 }
    }

    pub fn last_child_position(&self, pos: Pos) -> Pos {
        for (end, idx, child) in self.reverse_children(pos) {
            if child.flags & TRIVIA_FLAG != 0 {
                continue;
            }
            return Pos { byte: end, node: idx };
        }
        Pos { byte: 0, node: 0 }
    }

    fn bump_until_n(&mut self, n: usize, new_flags: u16, remap_kind: K) {
        if n < self.lookahead_index {
            return;
        }
        for i in self.lookahead_index..=n {
            let tok = self.lookahead[i];
            let k = tok.kind;
            if k == EndMarker {
                break;
            }
            let mut f = new_flags | (tok.flags & !NUMERIC_FLAGS);
            let is_trivia = k.is_whitespace();
            if is_trivia {
                f |= TRIVIA_FLAG;
            }
            let outk = if is_trivia || remap_kind == None { k } else { remap_kind };
            let prev = if i == self.lookahead_index { self.next_byte } else { self.lookahead[i - 1].next_byte };
            let byte_span = tok.next_byte - prev;
            self.output.push(GreenNode { kind: outk, flags: f, byte_span, orig_kind: k, node_span: 0, terminal: true });
            self.next_byte += byte_span;
        }
        self.lookahead_index = n + 1;
    }

    pub fn bump(&mut self, flags: u16, skip_newlines: bool, remap_kind: K) -> Pos {
        let n = self.lookahead_index(1, skip_newlines);
        self.bump_until_n(n, flags, remap_kind);
        self.position()
    }

    pub fn bump_error(&mut self, flags: u16, skip_newlines: bool, remap_kind: K) -> Pos {
        let emark = self.position();
        self.bump(flags, skip_newlines, remap_kind);
        self.emit(emark, Error, flags);
        self.diag();
        self.position()
    }

    pub fn bump_trivia(&mut self, skip_newlines: bool) -> Pos {
        let n = self.lookahead_index(1, skip_newlines);
        if n > 0 {
            self.bump_until_n(n - 1, EMPTY_FLAGS, None);
        }
        self.position()
    }

    pub fn bump_trivia_error(&mut self, flags: u16, skip_newlines: bool) -> Pos {
        let emark = self.position();
        self.bump_trivia(skip_newlines);
        self.emit(emark, Error, flags);
        self.diag();
        self.position()
    }

    pub fn bump_invisible(&mut self, kind: K, flags: u16) -> Pos {
        self.output.push(GreenNode { kind, flags, byte_span: 0, orig_kind: kind, node_span: 0, terminal: true });
        self.position()
    }

    pub fn bump_glue(&mut self, kind: K, flags: u16) -> Pos {
        let i = self.lookahead_index;
        let end_byte = self.lookahead[i + 1].next_byte;
        let byte_span = end_byte - self.next_byte;
        self.output.push(GreenNode { kind, flags, byte_span, orig_kind: kind, node_span: 0, terminal: true });
        self.next_byte += byte_span;
        self.lookahead_index += 2;
        self.position()
    }

    pub fn reset_node(&mut self, pos: Pos, kind: Option<K>, flags: Option<u16>) {
        let node = &mut self.output[pos.node - 1];
        if let Some(f) = flags {
            node.flags = f | (node.flags & NON_TERMINAL_FLAG);
        }
        if let Some(k) = kind {
            node.kind = k;
        }
    }

    pub fn steal_token_bytes(&mut self, pos: Pos, numbytes: usize) -> bool {
        let i = pos.node - 1;
        self.output[i].byte_span += numbytes;
        let t2 = &mut self.output[i + 1];
        let empty = t2.byte_span == numbytes;
        if empty {
            t2.kind = Tombstone;
            t2.flags = EMPTY_FLAGS;
        }
        t2.byte_span -= numbytes;
        empty
    }

    pub fn position(&self) -> Pos {
        Pos { byte: self.next_byte, node: self.output.len() }
    }

    pub fn emit(&mut self, mark: Pos, kind: K, flags: u16) -> Pos {
        let byte_span = self.next_byte - mark.byte;
        let node_span = self.output.len() - mark.node;
        self.output.push(GreenNode { kind, flags: flags | NON_TERMINAL_FLAG, byte_span, orig_kind: None, node_span, terminal: false });
        self.position()
    }

    pub fn emit_error(&mut self, mark: Pos, kind: K, flags: u16) -> Pos {
        self.diag();
        self.emit(mark, kind, flags)
    }

    pub fn textbuf(&self) -> &[u8] {
        self.text.as_bytes()
    }
}

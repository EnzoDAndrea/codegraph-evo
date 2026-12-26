// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// the children of JuliaSyntax's
// SyntaxNode built from the green output (porcelain/syntax_node.jl, core/tree_cursors.jl):
// trivia are dropped unless they are errors, TOMBSTONE nodes are skipped (the children of
// a non-terminal TOMBSTONE stay in its parent); `parens` nodes are kept.

use super::kinds::*;
use super::stream::GreenNode;

#[derive(Debug, Clone)]
pub struct TNode {
    pub kind: K,
    pub flags: u16,
    pub start: usize,
    pub end: usize,
    pub children: Vec<usize>,
    pub terminal: bool,
    /// Terminals: the token kind before remapping (an operator remapped to Identifier
    /// keeps its operator kind here).
    pub orig: K,
}

pub struct Tree {
    pub nodes: Vec<TNode>,
    pub root: Option<usize>,
}

impl Tree {
    pub fn build(green: &[GreenNode]) -> Tree {
        let mut nodes: Vec<TNode> = Vec::new();
        // (visible nodes contributed, green nodes covered)
        let mut stack: Vec<(Vec<usize>, usize)> = Vec::new();
        let mut pos = 0usize;
        for g in green.iter().skip(1) {
            let keep = g.flags & TRIVIA_FLAG == 0 || g.kind.is_error();
            if g.terminal {
                let start = pos;
                pos += g.byte_span;
                let visible = if keep && g.kind != Tombstone {
                    nodes.push(TNode { kind: g.kind, flags: g.flags, start, end: pos, children: Vec::new(), terminal: true, orig: g.orig_kind });
                    vec![nodes.len() - 1]
                } else {
                    Vec::new()
                };
                stack.push((visible, 1));
                continue;
            }
            let mut count = 0;
            let mut kids = Vec::new();
            while count < g.node_span {
                let item = stack.pop().expect("green tree underflow");
                count += item.1;
                kids.push(item);
            }
            kids.reverse();
            if g.kind == Tombstone {
                stack.extend(kids);
                stack.push((Vec::new(), 1));
                continue;
            }
            let children: Vec<usize> = kids.into_iter().flat_map(|k| k.0).collect();
            let visible = if keep {
                nodes.push(TNode { kind: g.kind, flags: g.flags & !NON_TERMINAL_FLAG, start: pos - g.byte_span, end: pos, children, terminal: false, orig: g.kind });
                vec![nodes.len() - 1]
            } else {
                Vec::new()
            };
            stack.push((visible, g.node_span + 1));
        }
        let root = stack.iter().flat_map(|s| s.0.iter().copied()).last();
        Tree { nodes, root }
    }

    pub fn node(&self, i: usize) -> &TNode {
        &self.nodes[i]
    }

    pub fn kind(&self, i: usize) -> K {
        self.nodes[i].kind
    }

    pub fn children(&self, i: usize) -> &[usize] {
        &self.nodes[i].children
    }

    pub fn child(&self, i: usize, n: usize) -> Option<usize> {
        self.nodes[i].children.get(n).copied()
    }
}

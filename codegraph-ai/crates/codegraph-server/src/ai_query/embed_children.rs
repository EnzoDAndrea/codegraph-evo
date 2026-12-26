// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the child texts that cover the whole text of a symbol within the model context.
use codegraph::NodeId;
use std::collections::HashMap;

/// Content bytes of a child at most (before the header).
pub(super) const CHUNK_BYTES: usize = 2048;
/// Trailing whole lines of a child repeated at the start of the next one, at most.
pub(super) const OVERLAP_BYTES: usize = 256;
/// Bytes of the `name: signature` header at most.
pub(super) const HEADER_BYTES: usize = 256;
/// Tokens of the context left to the model's special tokens.
pub(super) const CONTEXT_RESERVE: usize = 8;
/// Context assumed when the embedder reports none.
pub(super) const DEFAULT_CONTEXT: usize = 8192;
/// Part of the vector profile: changing any rule above changes the vectors.
pub(super) const CONTRACT: &str = "symbol-text-v2;parent-child;chunk=2048;overlap=256-fit;header=256;reserve=8";

/// The lines of one file that each symbol owns: every line inside at least one symbol range
/// (`line_start..=line_end`, 1-based) belongs to the symbol with the shortest range, the lowest
/// `NodeId` among equal ranges. Each owned line ends with `\n`; symbols without lines are absent.
pub(super) fn own_text(symbols: &[(NodeId, usize, usize)], source: &str) -> HashMap<NodeId, String> {
    let lines: Vec<&str> = source.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut order: Vec<_> = symbols.iter().filter(|(_, start, end)| *start > 0 && start <= end).collect();
    order.sort_by_key(|(id, start, end)| (end - start, *id));
    let mut owner: Vec<Option<NodeId>> = vec![None; lines.len() + 1];
    for (id, start, end) in order {
        for line in *start..=(*end).min(lines.len()) {
            owner[line].get_or_insert(*id);
        }
    }
    let mut own: HashMap<NodeId, String> = HashMap::new();
    for (line, id) in owner.iter().enumerate().skip(1) {
        if let Some(id) = id {
            let text = own.entry(*id).or_default();
            text.push_str(lines[line - 1]);
            text.push('\n');
        }
    }
    own
}

/// `name: signature` (or `name`), at most [`HEADER_BYTES`] bytes.
pub(super) fn header(name: &str, signature: &str) -> String {
    let full = if signature.is_empty() { name.to_owned() } else { format!("{name}: {signature}") };
    codegraph_parser_api::truncate_at_char_boundary(&full, HEADER_BYTES).to_owned()
}

/// Whether the parent vector already covers the symbol: its whole own text within the body the
/// parent includes, and the parent text within the context (bytes bound tokens for a byte-level
/// BPE).
pub(super) fn covered(own_bytes: usize, parent_body_bytes: usize, parent_text_bytes: usize, context: usize) -> bool {
    own_bytes <= parent_body_bytes + 1 && parent_text_bytes + CONTEXT_RESERVE <= context
}

/// The children of a symbol: its content (docstring, then own lines) cut into blocks of at most
/// `min(CHUNK_BYTES, context - reserve - header - 1)` bytes at line ends (a longer line at
/// character boundaries), each block after the first starting with the last whole lines of the
/// previous one up to [`OVERLAP_BYTES`] and as long as the next piece still fits; every child is
/// `header\nblock`.
pub(super) fn children(header: &str, doc: &str, own: &str, context: usize) -> Vec<String> {
    let budget = CHUNK_BYTES.min(context.saturating_sub(CONTEXT_RESERVE + header.len() + 1)).max(16);
    let content = if doc.is_empty() { own.to_owned() } else { format!("{doc}\n{own}") };
    let mut pieces: Vec<&str> = Vec::new();
    for line in content.split_inclusive('\n') {
        let mut rest = line;
        while rest.len() > budget {
            // budget >= 16 bytes: a char boundary (chars are <= 4 bytes) is never at 0
            let cut = codegraph_parser_api::truncate_at_char_boundary(rest, budget).len();
            pieces.push(&rest[..cut]);
            rest = &rest[cut..];
        }
        if !rest.is_empty() {
            pieces.push(rest);
        }
    }
    let mut out = Vec::new();
    let mut start = 0;
    while start < pieces.len() {
        let mut end = start;
        let mut bytes = 0;
        while end < pieces.len() && bytes + pieces[end].len() <= budget {
            bytes += pieces[end].len();
            end += 1;
        }
        let end = end.max(start + 1);
        out.push(format!("{header}\n{}", pieces[start..end].concat()));
        if end == pieces.len() {
            break;
        }
        // overlap: trailing whole pieces of this block, never the whole block, and only as much as
        // leaves room for the next piece (no child made of overlap only)
        let mut next = end;
        let mut overlap = 0;
        let room = budget.saturating_sub(pieces[end].len());
        while next > start + 1 && overlap + pieces[next - 1].len() <= OVERLAP_BYTES.min(room) {
            overlap += pieces[next - 1].len();
            next -= 1;
        }
        start = next;
    }
    out
}

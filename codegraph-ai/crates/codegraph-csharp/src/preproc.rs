// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! a source the grammar rejects because both
//! branches of a `#if … #else/#elif … #endif` are parsed as one text (`T M() =>` followed by two alternative
//! expressions) is parsed again with the `#elif`/`#else` branches blanked, as the C parser does: every
//! byte of those lines but the line ends becomes a space, so offsets, lines and columns stay those of the file.
//! The directive lines of such a group are blanked too (the grammar does not accept them inside an
//! expression); the group's byte range is returned so that what its first branch declares or calls stays
//! conditional, as under any `#if`.
//! a group without an alternative inside a declaration (`#if` in a base list, before `=>`) breaks the
//! grammar too: its directive lines are blanked and its content kept (declared `guarded`), then, group by group, the
//! reading with the fewest errors is taken (directives kept, directives blanked, whole group blanked).
//! the groups the grammar reads as they are written
//! keep all their branches; the branches taken out of the others are read apart (`alternatives`).
use std::borrow::Cow;

fn directive(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('#')?.trim_start();
    Some(rest.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or(""))
}

fn has_error(text: &str) -> bool {
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&tree_sitter_c_sharp::LANGUAGE.into()).is_err() {
        return true;
    }
    parser.parse(text, None).is_none_or(|t| t.root_node().has_error())
}

/// How the grammar reads a source with `#if` groups.
pub(crate) struct Prepared<'s> {
    pub(crate) text: Cow<'s, str>,
    /// The groups of which only one branch (or nothing) is left.
    pub(crate) conditional: Vec<(usize, usize)>,
    /// The groups whose content is kept without their directives: everything there is under one `#if`.
    pub(crate) guarded: Vec<(usize, usize)>,
    /// The grammar still rejects parts of the text.
    pub(crate) partial: bool,
}

/// One `#if … #endif` group: its lines, its directive lines, the lines of its alternative branches.
struct Region {
    first: usize,
    last: usize,
    directives: Vec<usize>,
    alternatives: Vec<usize>,
    parent: Option<usize>,
}

fn regions(source: &str, lines: &[(usize, usize)]) -> Vec<Region> {
    let mut out: Vec<Region> = Vec::new();
    let mut open: Vec<(usize, bool)> = Vec::new();
    for (k, &(start, end)) in lines.iter().enumerate() {
        match directive(&source[start..end]) {
            Some("if") => {
                out.push(Region { first: k, last: usize::MAX, directives: vec![k], alternatives: Vec::new(), parent: open.last().map(|x| x.0) });
                for &(g, hidden) in &open {
                    if hidden {
                        out[g].alternatives.push(k);
                    }
                }
                open.push((out.len() - 1, false));
            }
            Some("elif" | "else") if !open.is_empty() => {
                let last = open.len() - 1;
                for &(g, hidden) in &open[..last] {
                    if hidden {
                        out[g].alternatives.push(k);
                    }
                }
                open[last].1 = true;
                out[open[last].0].directives.push(k);
            }
            Some("endif") if !open.is_empty() => {
                let (g, _) = open.pop().unwrap();
                out[g].directives.push(k);
                out[g].last = k;
                for &(o, hidden) in &open {
                    if hidden {
                        out[o].alternatives.push(k);
                    }
                }
            }
            _ => {
                for &(g, hidden) in &open {
                    if hidden {
                        out[g].alternatives.push(k);
                    }
                }
            }
        }
    }
    out.retain(|r| r.last != usize::MAX);
    out
}

fn blank_lines(source: &str, lines: &[(usize, usize)], blank: &[bool]) -> String {
    let mut out = source.as_bytes().to_vec();
    for (k, &(start, end)) in lines.iter().enumerate() {
        if blank[k] {
            for byte in &mut out[start..end] {
                if *byte != b'\n' && *byte != b'\r' {
                    *byte = b' ';
                }
            }
        }
    }
    // only whole lines were overwritten with ASCII spaces: the text stays UTF-8
    String::from_utf8(out).expect("whole lines blanked")
}

/// The number of syntax errors of a text (0: accepted).
fn errors(text: &str) -> usize {
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&tree_sitter_c_sharp::LANGUAGE.into()).is_err() {
        return usize::MAX;
    }
    let Some(tree) = parser.parse(text, None) else { return usize::MAX };
    let mut count = 0;
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.is_error() || n.is_missing() {
            // the size of what is not read matters more than the number of places
            count += 1 + n.end_byte() - n.start_byte();
            continue;
        }
        if n.has_error() {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
        }
    }
    count
}

/// at most this many groups are tried one by one (two parses each).
const TRIED: usize = 40;
/// at most this many parses to find the groups the grammar reads as they are written.
const RESTORED: usize = 64;

/// How each group of a source is read: as written, without its directives and its alternative branches, not at all.
const WRITTEN: u8 = 0;
const FIRST: u8 = 1;
const BLANK: u8 = 2;

fn lines_of(source: &str) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < source.len() {
        let end = source[start..].find('\n').map(|i| start + i + 1).unwrap_or(source.len());
        lines.push((start, end));
        start = end;
    }
    lines
}

fn render(source: &str, lines: &[(usize, usize)], groups: &[Region], state: &[u8]) -> String {
    let mut blank = vec![false; lines.len()];
    for (g, s) in groups.iter().zip(state) {
        match *s {
            WRITTEN => {}
            FIRST => g.directives.iter().chain(&g.alternatives).for_each(|k| blank[*k] = true),
            _ => (g.first..=g.last).for_each(|k| blank[k] = true),
        }
    }
    blank_lines(source, lines, &blank)
}

/// gives back their branches to the groups the grammar reads as written: all of `open` at once, else by
/// halves.
fn restore(source: &str, lines: &[(usize, usize)], groups: &[Region], state: &mut Vec<u8>, open: &[usize], best: usize, left: &mut usize) {
    if open.is_empty() || *left == 0 {
        return;
    }
    *left -= 1;
    let mut tried = state.clone();
    open.iter().for_each(|&g| tried[g] = WRITTEN);
    if errors(&render(source, lines, groups, &tried)) <= best {
        *state = tried;
    } else if open.len() > 1 {
        let (a, b) = open.split_at(open.len() / 2);
        restore(source, lines, groups, state, a, best, left);
        restore(source, lines, groups, state, b, best, left);
    }
}

/// The reading of each group and what the grammar still rejects; None: the source as it is.
fn read(source: &str, lines: &[(usize, usize)], groups: &[Region]) -> Option<(Vec<u8>, usize)> {
    if groups.is_empty() {
        return None;
    }
    let branched = |g: &Region| g.directives.len() > 2;
    let any = groups.iter().any(branched);
    // the groups with alternatives reduced to their first branch
    let mut state: Vec<u8> = groups.iter().map(|g| if branched(g) { FIRST } else { WRITTEN }).collect();
    let mut best = if any { errors(&render(source, lines, groups, &state)) } else { usize::MAX };
    if best > 0 {
        let mut tight = vec![FIRST; groups.len()];
        let mut fewest = errors(&render(source, lines, groups, &tight));
        if fewest > 0 && groups.len() <= TRIED {
            for g in 0..groups.len() {
                for option in [WRITTEN, BLANK] {
                    if option == WRITTEN && !groups[g].alternatives.is_empty() {
                        continue;
                    }
                    let mut tried = tight.clone();
                    tried[g] = option;
                    let e = errors(&render(source, lines, groups, &tried));
                    if e < fewest {
                        fewest = e;
                        tight = tried;
                    }
                }
                if fewest == 0 {
                    break;
                }
            }
        }
        if fewest > 0 && !any {
            return None;
        }
        if fewest < best {
            (state, best) = (tight, fewest);
        }
    }
    let open: Vec<usize> = (0..groups.len()).filter(|&g| state[g] == FIRST && branched(&groups[g])).collect();
    restore(source, lines, groups, &mut state, &open, best, &mut RESTORED.clone());
    Some((state, best))
}

/// The text to parse and its conditional ranges: the source itself when the grammar accepts it, else the source where the groups
/// the grammar does not read are reduced to their first branch, else the reading with the fewest errors. A source without `#if`
/// groups, or without alternative branches that no reading makes valid, is returned unchanged (its syntax error stays an error).
pub(crate) fn prepare(source: &str) -> Prepared<'_> {
    let whole = |partial| Prepared { text: Cow::Borrowed(source), conditional: Vec::new(), guarded: Vec::new(), partial };
    if !has_error(source) {
        return whole(false);
    }
    let lines = lines_of(source);
    let groups = regions(source, &lines);
    let Some((state, best)) = read(source, &lines, &groups) else { return whole(false) };
    let text = render(source, &lines, &groups, &state);
    let (mut conditional, mut guarded) = (Vec::new(), Vec::new());
    for (i, g) in groups.iter().enumerate() {
        let parents = || std::iter::successors(g.parent, |p| groups[*p].parent);
        // inside a group that is not read, or in a branch that was taken out
        if parents().any(|p| state[p] == BLANK || state[p] == FIRST && groups[p].alternatives.contains(&g.first)) {
            continue;
        }
        let range = (lines[g.first].0, lines[g.last].1);
        match state[i] {
            BLANK => conditional.push(range),
            FIRST if g.directives.len() > 2 => conditional.push(range),
            FIRST => guarded.push(range),
            _ => {}
        }
    }
    Prepared { text: Cow::Owned(text), conditional, guarded, partial: best > 0 }
}

/// a reading of the source that shows the branches `prepare` left out.
pub(crate) struct Alternative {
    pub(crate) text: String,
    /// The bytes of the branches shown here.
    pub(crate) shown: Vec<(usize, usize)>,
}

/// the readings that show the branches the main text does not have: the second branch of every group
/// reduced to its first one, then the third, and so on.
pub(crate) fn alternatives(source: &str) -> Vec<Alternative> {
    if !source.contains('#') || !has_error(source) {
        return Vec::new();
    }
    let lines = lines_of(source);
    let groups = regions(source, &lines);
    let Some((mut state, _)) = read(source, &lines, &groups) else { return Vec::new() };
    let out = show(source, &lines, &groups, &state);
    if out.iter().all(|a| !has_error(&a.text)) {
        return out;
    }
    // a group inside a branch taken out may not be readable as written either
    let hidden: Vec<usize> = (0..groups.len()).filter(|&i| {
        std::iter::successors(groups[i].parent, |p| groups[*p].parent).any(|p| state[p] != WRITTEN && groups[p].alternatives.contains(&groups[i].first))
    }).collect();
    if hidden.is_empty() {
        return out;
    }
    hidden.iter().for_each(|&i| state[i] = FIRST);
    let flat = show(source, &lines, &groups, &state);
    let total = |list: &[Alternative]| list.iter().map(|a| errors(&a.text)).sum::<usize>();
    if total(&flat) < total(&out) { flat } else { out }
}

fn show(source: &str, lines: &[(usize, usize)], groups: &[Region], state: &[u8]) -> Vec<Alternative> {
    let mut out = Vec::new();
    for k in 1..=8 {
        let mut blank = vec![false; lines.len()];
        let mut shown = Vec::new();
        for (g, s) in groups.iter().zip(state) {
            // the branches of a group are the lines between its directives
            let branches = g.directives.len().saturating_sub(1);
            if *s == WRITTEN {
                continue;
            }
            g.directives.iter().for_each(|d| blank[*d] = true);
            if branches < 2 {
                if *s == BLANK && k == 1 {
                    // what no reading had room for is read alone
                    shown.push((lines[g.first + 1].0, lines[g.last].0));
                } else if *s == BLANK {
                    (g.first..=g.last).for_each(|l| blank[l] = true);
                }
                continue;
            }
            let first_shown = usize::from(*s != BLANK);
            let at = (k - 1 + first_shown).min(branches - 1);
            for b in (0..branches).filter(|b| *b != at) {
                (g.directives[b]..g.directives[b + 1]).for_each(|l| blank[l] = true);
            }
            if k - 1 + first_shown < branches && g.directives[at] + 1 < g.directives[at + 1] {
                shown.push((lines[g.directives[at] + 1].0, lines[g.directives[at + 1]].0));
            }
        }
        if shown.is_empty() {
            break;
        }
        out.push(Alternative { text: blank_lines(source, lines, &blank), shown });
    }
    out
}

// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! which assignments of a name (or of an attribute) hold where it is used. The regions of a function are
//! run in the order the language runs them: branches apart, loops with their later rounds, `break`, `continue` and
//! `else`, `try` with an exception anywhere in its body, `finally`, `with`, `match` and `switch`.
use super::ir::*;

/// How a region takes part in the statement it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Role {
    /// Runs once.
    Once,
    /// May not run.
    Maybe,
    Loop(Round),
    /// The condition of the loop around it: the loop ends after it.
    Test,
    /// `for (…; …; update)`: after the body.
    Update,
    /// The body of a `with` over these objects, one of which may swallow an exception.
    With(Vec<ExprId>),
    /// The statement of a label that is no loop.
    Labeled,
    /// A part of a statement with several.
    In(u32, Part),
    /// The body of a function: run by a call.
    Frame,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Round {
    /// The body may not run.
    While,
    /// Only `break` leaves it.
    Endless,
    /// The body runs at least once.
    Do,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Part {
    /// A condition: runs when the arms before it did not.
    Test,
    /// A `case` pattern with its guard: may bind names and still not lead to its arm.
    Guard,
    Arm,
    Loop(Round),
    /// `else` of a loop or of a `try`.
    Else,
    Body,
    Handler,
    Finally,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Group {
    /// One of the arms runs; none may, unless exhaustive.
    Choice { exhaustive: bool },
    /// An arm goes on in the next one unless it leaves (`switch`).
    Switch { exhaustive: bool },
    Loop,
    Try,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Jump {
    Return,
    Raise,
    Break(Option<String>),
    Continue(Option<String>),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Event {
    Jump(usize),
    Block(BlockId),
}

/// The regions and the jumps of each region, in order.
#[derive(Debug, Default)]
pub(crate) struct Order {
    events: Vec<Vec<(u32, Event)>>,
    /// A jump somewhere inside.
    leaves: Vec<bool>,
}

impl Order {
    pub fn of(blocks: &[Block], jumps: &[(BlockId, u32, Jump)]) -> Self {
        let mut events: Vec<Vec<(u32, Event)>> = vec![Vec::new(); blocks.len()];
        let mut leaves = vec![false; blocks.len()];
        for (i, (block, at, _)) in jumps.iter().enumerate() {
            events[*block as usize].push((*at, Event::Jump(i)));
            leaves[*block as usize] = true;
        }
        for (id, block) in blocks.iter().enumerate() {
            if let (Some(p), false) = (block.parent, block.kind == BlockKind::Func) {
                events[p as usize].push((block.at, Event::Block(id as BlockId)));
            }
        }
        // a region comes after the one around it
        for id in (0..blocks.len()).rev() {
            if let (Some(p), true, false) = (blocks[id].parent, leaves[id], blocks[id].kind == BlockKind::Func) {
                leaves[p as usize] = true;
            }
        }
        for list in &mut events {
            list.sort_by_key(|(at, e)| (*at, matches!(e, Event::Block(_))));
        }
        Order { events, leaves }
    }
}

/// The assignments that may hold at a place; `None` where no run comes. Bit 0: none of them ran.
type State = Option<Vec<u64>>;

fn add(to: &mut State, from: &State) {
    match (to.as_mut(), from) {
        (_, None) => {}
        (None, Some(_)) => *to = from.clone(),
        (Some(a), Some(b)) => a.iter_mut().zip(b).for_each(|(a, b)| *a |= b),
    }
}

/// What a `break` or a `continue` may lead out of.
struct Around {
    label: Option<String>,
    /// `break` without a label stops here.
    breaks: bool,
    round: bool,
    after: State,
    again: State,
    /// Where a loop with a condition ends.
    done: State,
}

pub(super) struct Reach<'u> {
    /// By position in the list given.
    pub binds: Vec<&'u Bind>,
    /// A way there runs none of them.
    pub none: bool,
}

struct Run<'a, 'u> {
    u: &'u Unit,
    /// The assignments of each region, by position.
    binds: std::collections::HashMap<BlockId, Vec<(u32, usize)>>,
    all: &'a [&'u Bind],
    /// The regions with an assignment or with the use.
    touched: std::collections::HashSet<BlockId>,
    query: Option<(u32, BlockId)>,
    seen: State,
    returned: State,
    around: Vec<Around>,
    loops: usize,
    swallows: &'a dyn Fn(&[ExprId]) -> bool,
}

impl<'u> Run<'_, 'u> {
    /// `state` or any assignment inside the regions.
    fn wide(&self, state: &State, inside: &[BlockId]) -> State {
        let mut out = state.clone()?;
        for (i, b) in self.all.iter().enumerate() {
            if inside.iter().any(|k| self.u.within(b.block, *k)) {
                out[(i + 1) / 64] |= 1 << ((i + 1) % 64);
            }
        }
        Some(out)
    }

    fn jump(&mut self, jump: &Jump, state: State) {
        match jump {
            Jump::Return => add(&mut self.returned, &state),
            Jump::Raise => {}
            Jump::Break(label) | Jump::Continue(label) => {
                let again = matches!(jump, Jump::Continue(_));
                let to = self.around.iter_mut().rev().find(|a| match label {
                    Some(name) => a.label.as_ref() == Some(name),
                    None => if again { a.round } else { a.breaks },
                });
                if let Some(a) = to {
                    add(if again { &mut a.again } else { &mut a.after }, &state);
                }
            }
        }
    }

    fn block(&mut self, id: BlockId, state: State) -> State {
        if !self.touched.contains(&id) && !self.u.order.leaves[id as usize] {
            return state;
        }
        let u = self.u;
        let mut state = state;
        let events = &u.order.events[id as usize];
        let binds = self.binds.get(&id).cloned().unwrap_or_default();
        let mut asked = self.query.filter(|(_, b)| *b == id).map(|(pos, _)| pos);
        let (mut e, mut b) = (0, 0);
        let mut done: Vec<u32> = Vec::new();
        while e < events.len() || b < binds.len() {
            let bind = b < binds.len() && (e >= events.len() || binds[b].0 <= events[e].0);
            let at = if bind { binds[b].0 } else { events[e].0 };
            if asked.is_some_and(|pos| at > pos) {
                asked = None;
                add(&mut self.seen, &state);
            }
            if bind {
                let bit = binds[b].1 + 1;
                if let Some(s) = &mut state {
                    s.iter_mut().for_each(|w| *w = 0);
                    s[bit / 64] = 1 << (bit % 64);
                }
                b += 1;
                continue;
            }
            match events[e].1 {
                Event::Jump(j) => {
                    let state = std::mem::take(&mut state);
                    self.jump(&u.jumps[j].2, state);
                }
                Event::Block(k) => match &u.blocks[k as usize].role {
                    Role::In(group, _) => {
                        if !done.contains(group) {
                            done.push(*group);
                            let parts: Vec<(BlockId, Part)> = events[e..].iter().filter_map(|(_, ev)| match ev {
                                Event::Block(k) => match u.blocks[*k as usize].role {
                                    Role::In(g, part) if g == *group => Some((*k, part)),
                                    _ => None,
                                },
                                Event::Jump(_) => None,
                            }).collect();
                            state = self.group(u.groups[*group as usize], &parts, state);
                        }
                    }
                    _ => state = self.region(k, state),
                },
            }
            e += 1;
        }
        if asked.is_some() {
            add(&mut self.seen, &state);
        }
        state
    }

    fn region(&mut self, id: BlockId, state: State) -> State {
        let u = self.u;
        match &u.blocks[id as usize].role {
            Role::Once | Role::Frame | Role::In(..) => self.block(id, state),
            Role::Maybe => {
                let mut out = self.block(id, state.clone());
                add(&mut out, &state);
                out
            }
            Role::Loop(round) => {
                let (mut out, after) = self.rounds(id, *round, state);
                add(&mut out, &after);
                out
            }
            Role::Test => {
                let mut state = state;
                // `do { … continue; } while (test)`
                if let Some(a) = self.around.iter().rev().find(|a| a.round) {
                    let again = a.again.clone();
                    add(&mut state, &again);
                }
                let out = self.block(id, state);
                if let Some(a) = self.around.iter_mut().rev().find(|a| a.round) {
                    add(&mut a.done, &out);
                }
                out
            }
            // run by the loop
            Role::Update => state,
            Role::With(items) => {
                let mut out = self.block(id, state.clone());
                if self.touched.contains(&id) && (self.swallows)(items) {
                    let wide = self.wide(&state, &[id]);
                    add(&mut out, &wide);
                }
                out
            }
            Role::Labeled => {
                self.around.push(Around { label: u.blocks[id as usize].label.clone(), breaks: false, round: false, after: None, again: None, done: None });
                let mut out = self.block(id, state);
                if let Some(a) = self.around.pop() {
                    add(&mut out, &a.after);
                }
                out
            }
        }
    }

    /// The states after a loop: ended by itself, and by `break`.
    fn rounds(&mut self, id: BlockId, round: Round, state: State) -> (State, State) {
        let u = self.u;
        if !self.touched.contains(&id) && !u.order.leaves[id as usize] {
            // nothing in it counts
            return (state.filter(|_| round != Round::Endless), None);
        }
        let children: Vec<BlockId> = u.order.events[id as usize].iter().filter_map(|(_, e)| if let Event::Block(k) = e { Some(*k) } else { None }).collect();
        let is = |role: Role| children.iter().copied().find(|k| u.blocks[*k as usize].role == role);
        let (test, update) = (is(Role::Test), is(Role::Update));
        self.around.push(Around { label: u.blocks[id as usize].label.clone(), breaks: true, round: true, after: None, again: None, done: None });
        self.loops += 1;
        let mut head = state;
        // the first round shows what a round leaves for the next; the second sees both
        let rounds = if self.loops > 6 {
            head = self.wide(&head, &[id]);
            1
        } else {
            2
        };
        let mut end: State = None;
        for _ in 0..rounds {
            end = self.block(id, head.clone());
            if let (Some(a), true) = (self.around.last(), round != Round::Do || test.is_none()) {
                let again = a.again.clone();
                add(&mut end, &again);
            }
            if let Some(update) = update {
                end = self.block(update, end);
            }
            let before = head.clone();
            add(&mut head, &end);
            if head == before {
                break;
            }
        }
        self.loops -= 1;
        let Some(a) = self.around.pop() else { return (None, None) };
        let out = match (round, test) {
            (Round::Endless, _) => None,
            (_, Some(_)) => a.done,
            (Round::Do, None) => end,
            (Round::While, None) => head,
        };
        (out, a.after)
    }

    fn group(&mut self, group: Group, parts: &[(BlockId, Part)], state: State) -> State {
        match group {
            Group::Choice { exhaustive } => {
                let mut out: State = None;
                let mut rest = state;
                let mut into: Option<State> = None;
                for (id, part) in parts {
                    match part {
                        Part::Test => rest = self.block(*id, rest),
                        Part::Guard => {
                            let matched = self.block(*id, rest.clone());
                            add(&mut rest, &matched);
                            into = Some(matched);
                        }
                        _ => {
                            let state = into.take().unwrap_or_else(|| rest.clone());
                            let after = self.block(*id, state);
                            add(&mut out, &after);
                        }
                    }
                }
                if !exhaustive {
                    add(&mut out, &rest);
                }
                out
            }
            Group::Switch { exhaustive } => {
                self.around.push(Around { label: None, breaks: true, round: false, after: None, again: None, done: None });
                let mut last: State = None;
                for (id, _) in parts {
                    add(&mut last, &state);
                    last = self.block(*id, last);
                }
                if let Some(a) = self.around.pop() {
                    add(&mut last, &a.after);
                }
                if !exhaustive {
                    add(&mut last, &state);
                }
                last
            }
            Group::Loop => {
                let (mut out, mut after) = (state, None);
                for (id, part) in parts {
                    match part {
                        Part::Loop(round) => (out, after) = self.rounds(*id, *round, out),
                        _ => out = self.block(*id, out),
                    }
                }
                add(&mut out, &after);
                out
            }
            Group::Try => {
                let of = |wanted: Part| parts.iter().filter(move |(_, p)| *p == wanted).map(|(id, _)| *id).collect::<Vec<_>>();
                let (body, handlers, otherwise, last) = (of(Part::Body), of(Part::Handler), of(Part::Else), of(Part::Finally));
                // the jumps out of the statement run `finally` on their way
                let outer: Vec<(State, State)> = if last.is_empty() { Vec::new() } else {
                    self.around.iter_mut().map(|a| (a.after.take(), a.again.take())).collect()
                };
                let returned = if last.is_empty() { None } else { self.returned.take() };
                // an exception may leave the body anywhere
                let mut raised = self.wide(&state, &body);
                // but not after its last assignment, when nothing that may raise follows
                if let Some(state_bits) = &mut raised {
                    for (i, b) in self.all.iter().enumerate().filter(|(_, b)| body.contains(&b.block)) {
                        let kept = state.as_ref().is_some_and(|s| s[(i + 1) / 64] & (1 << ((i + 1) % 64)) != 0);
                        let followed = || self.u.sites.iter().any(|s| s.bytes.0 >= b.at && body.iter().any(|k| self.u.within(self.u.expr(s.expr).block, *k)))
                            || self.u.jumps.iter().any(|(k, at, j)| *at >= b.at && *j == Jump::Raise && body.iter().any(|b| self.u.within(*k, *b)));
                        if !kept && !followed() {
                            state_bits[(i + 1) / 64] &= !(1 << ((i + 1) % 64));
                        }
                    }
                }
                let mut out = state;
                for id in body.iter().chain(&otherwise) {
                    out = self.block(*id, out);
                }
                for id in &handlers {
                    let after = self.block(*id, raised.clone());
                    add(&mut out, &after);
                }
                for id in &last {
                    // it runs however the rest ended; what follows it only when the rest ended well
                    let before: Vec<BlockId> = handlers.iter().chain(&otherwise).copied().collect();
                    let any = self.wide(&raised, &before);
                    let _ = self.block(*id, any);
                    out = self.block(*id, out);
                    for i in 0..self.around.len() {
                        let (after, again) = (self.around[i].after.take(), self.around[i].again.take());
                        let (after, again) = (self.block(*id, after), self.block(*id, again));
                        add(&mut self.around[i].after, &after);
                        add(&mut self.around[i].again, &again);
                    }
                    let left = self.returned.take();
                    let left = self.block(*id, left);
                    add(&mut self.returned, &left);
                }
                for (a, (after, again)) in self.around.iter_mut().zip(&outer) {
                    add(&mut a.after, after);
                    add(&mut a.again, again);
                }
                add(&mut self.returned, &returned);
                out
            }
        }
    }
}

impl Unit {
    /// The assignments of `all`, every one in the body `frame`, that may hold at a place of that body, or once it has ended.
    pub(super) fn reach<'u>(&'u self, all: &[&'u Bind], frame: BlockId, at: Option<(u32, BlockId)>, swallows: &dyn Fn(&[ExprId]) -> bool) -> Reach<'u> {
        let mut run = Run {
            u: self, binds: Default::default(), all, touched: Default::default(), query: at, seen: None, returned: None, around: Vec::new(), loops: 0, swallows,
        };
        for (i, b) in all.iter().enumerate() {
            run.binds.entry(b.block).or_default().push((b.at, i));
        }
        run.binds.values_mut().for_each(|l| l.sort_by_key(|(at, _)| *at));
        for block in all.iter().map(|b| b.block).chain(at.map(|(_, b)| b)) {
            let mut k = Some(block);
            while let Some(id) = k.filter(|id| run.touched.insert(*id)) {
                k = if id == frame { None } else { self.blocks[id as usize].parent };
            }
        }
        let mut start = vec![0u64; all.len() / 64 + 1];
        start[0] = 1;
        let mut end = run.block(frame, Some(start));
        add(&mut end, &run.returned);
        let state = if at.is_some() { run.seen } else { end };
        let has = |bit: usize| state.as_ref().is_some_and(|s| s[bit / 64] & (1 << (bit % 64)) != 0);
        Reach { binds: all.iter().enumerate().filter(|(i, _)| has(i + 1)).map(|(_, b)| *b).collect(), none: has(0) }
    }
}

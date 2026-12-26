// Written by Enzo D'Andrea <dandreaenzo@gmail.com> for this fork; it keeps the original copyright notice below
//   because it builds on the original CodeGraph code.
// Copyright 2025-2026 Andrey Vasilevsky <anvanster@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! a question against every vector of the repository, exactly.
//!
//! The sums run in 16 independent lanes, written as ordinary Rust: the compiler computes them side by side, and since the
//! order of the additions is fixed the score is the same on every machine, with any number of threads.

use codegraph::NodeId;
use std::collections::HashMap;
use std::time::Instant;

const LANES: usize = 16;
/// Fewer symbols than this are not worth a thread.
const PER_THREAD: usize = 8192;
const MAX_THREADS: usize = 4;

/// (Σ a·b, Σ b·b).
fn dot_and_square(a: &[f32], b: &[f32]) -> (f32, f32) {
    let (mut dot, mut square) = ([0f32; LANES], [0f32; LANES]);
    let (mut xs, mut ys) = (a.chunks_exact(LANES), b.chunks_exact(LANES));
    for (x, y) in (&mut xs).zip(&mut ys) {
        for i in 0..LANES {
            dot[i] += x[i] * y[i];
            square[i] += y[i] * y[i];
        }
    }
    for (i, (x, y)) in xs.remainder().iter().zip(ys.remainder()).enumerate() {
        dot[i] += x * y;
        square[i] += y * y;
    }
    (dot.iter().sum(), square.iter().sum())
}

/// A vector to compare with many others: its length is computed once.
pub(super) struct Probe<'a> {
    vector: &'a [f32],
    norm: f32,
}

impl<'a> Probe<'a> {
    pub(super) fn new(vector: &'a [f32]) -> Self {
        Self { vector, norm: dot_and_square(vector, vector).1.sqrt() }
    }

    /// Cosine similarity; 0 when one of the two has no length.
    pub(super) fn cosine(&self, other: &[f32]) -> f32 {
        let (dot, square) = dot_and_square(self.vector, other);
        let norm = square.sqrt();
        if self.norm == 0.0 || norm == 0.0 { 0.0 } else { dot / (self.norm * norm) }
    }

    /// the similarity of a symbol, the best of its parent vector and its child vectors.
    pub(super) fn best(&self, parent: &[f32], children: Option<&Vec<Vec<f32>>>) -> f32 {
        children.into_iter().flatten().map(|child| self.cosine(child)).fold(self.cosine(parent), f32::max)
    }

    /// The admitted symbols with a similarity above `least`, in no particular order; the ones not read before `deadline` are left out.
    pub(super) fn scan(
        &self,
        parents: &HashMap<NodeId, Vec<f32>>,
        children: &HashMap<NodeId, Vec<Vec<f32>>>,
        least: f32,
        admits: impl Fn(NodeId) -> bool + Sync,
        deadline: Option<Instant>,
    ) -> Vec<(NodeId, f32)> {
        let all: Vec<(NodeId, &Vec<f32>)> = parents.iter().map(|(id, vector)| (*id, vector)).collect();
        let part = |symbols: &[(NodeId, &Vec<f32>)]| {
            let mut out = Vec::with_capacity(symbols.len());
            for (i, (id, vector)) in symbols.iter().enumerate() {
                if i % 128 == 0 && deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    break;
                }
                if !admits(*id) {
                    continue;
                }
                let score = self.best(vector, children.get(id));
                if score > least {
                    out.push((*id, score));
                }
            }
            out
        };
        let cores = std::thread::available_parallelism().map_or(1, usize::from).min(MAX_THREADS);
        let threads = (all.len() / PER_THREAD).clamp(1, cores);
        if threads == 1 {
            return part(&all);
        }
        std::thread::scope(|scope| {
            let part = &part;
            let handles: Vec<_> = all.chunks(all.len().div_ceil(threads)).map(|symbols| scope.spawn(move || part(symbols))).collect();
            handles.into_iter().flat_map(|handle| handle.join().unwrap_or_default()).collect()
        })
    }
}

/// The first `k` of `items` in `order`, sorted: a selection, then a sort of the selected ones only.
pub(super) fn first_k<T>(mut items: Vec<T>, k: usize, order: impl Fn(&T, &T) -> std::cmp::Ordering) -> Vec<T> {
    if k == 0 {
        return Vec::new();
    }
    if items.len() > k {
        items.select_nth_unstable_by(k - 1, &order);
        items.truncate(k);
    }
    items.sort_by(&order);
    items
}

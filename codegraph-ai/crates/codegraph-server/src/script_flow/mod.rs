// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the types of Python, TypeScript and
//! JavaScript receivers, read from the scopes, assignments, type tests and written types of the source.
//!
//! The open sites of these languages are decided here alone. The answer is an edge only when the source proves one target;
//! `Blocked` when the source shows the receiver is something else or may be several things; `Unknown` when the form is not
//! read here.
mod constructors;
mod ecma;
mod eval;
mod flow;
mod ir;
mod library;
mod lower;
mod python;
mod python_bases;
mod python_names;
mod review;
mod references;
mod resolve;

pub(crate) use eval::Scripts;
pub(crate) use references::relink;
pub(crate) use review::{apply as apply_reviews, restore as restore_reviewed};

use codegraph::NodeId;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    Edge(NodeId, &'static str),
    /// A construction of this class, with the constructor it writes itself.
    Construct { class: NodeId, constructor: Option<NodeId> },
    /// The receiver has this class, which does not declare the method.
    Typed(String),
    Blocked,
    /// Every method the call may run, one per class the receiver may be.
    Alternatives(Vec<NodeId>, &'static str),
    /// The callee holds a function value: this one, when it is known (a variable, an attribute given a function).
    Held(Option<NodeId>),
    Unknown,
}

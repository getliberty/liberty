//! Traversal chains (`a.b`, `a[…]`, `a[]`, `a{…}`, `a->`): classified
//! steps ([`chain`]) composed with the groq-js traversal algebra
//! ([`algebra`]).

mod algebra;
mod chain;
mod legacy;

pub(super) use algebra::compose;
pub(super) use chain::{Step, StepKind, lower, slice_end};

//! The operations, each applied to the value holding its targets.
//!
//! Ported from `@sanity/mutator` 6.26.0, MIT; see `THIRD-PARTY-NOTICES`.

mod attribute;
mod indices;
mod insert;
mod leaf;
mod operation;
mod set;
mod set_if_missing;
mod unset;

pub(crate) use indices::prepare_edits;
pub(crate) use operation::Operation;

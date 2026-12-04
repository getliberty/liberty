//! The operators' evaluation, out of line from `Evaluator::eval`, the hot
//! recursion, which only dispatches here:
//!
//! - `apply`: binary, logical, range and `match` operators;
//! - `member`: array membership for `in` and `references`;
//! - `operand`: operands read in place, and attribute lookups;
//! - `sets`: building, retaining and releasing membership sets;
//! - `site`: the identity per-evaluation caches key on.

mod apply;
pub(crate) mod member;
pub(crate) mod operand;
mod sets;
mod site;

pub(crate) use apply::{apply, binary, logic, range, text_match};
pub(crate) use site::Site;

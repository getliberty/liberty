//! How each family of IR node evaluates, out of line from
//! `Evaluator::eval` (the hot recursion, which only dispatches here) and
//! `Evaluator::each` (streaming):
//!
//! - `operator`: unary, binary, logical, range and `match` operators,
//!   with `operator::member` for `in` and `references` and
//!   `operator::operand` for operands read in place;
//! - `object`: array and object construction;
//! - `traverse`: the traversal chain (access, filter, map, projection),
//!   with `position` for `[n]` and negative slices and `window` for
//!   non-negative ones;
//! - `deref`: `->`.

pub(crate) mod deref;
pub(crate) mod object;
pub(crate) mod operator;
pub(crate) mod position;
pub(crate) mod traverse;
mod window;

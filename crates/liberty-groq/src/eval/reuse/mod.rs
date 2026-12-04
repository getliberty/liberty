//! Reusing shared subqueries (`NodeKind::Shared`, `lower::hoist`): a
//! subquery that reads no scope is evaluated once per evaluation and its
//! value reused.
//!
//! **Charging.** Sharing never makes a query fail a limit the unshared run
//! passes: no use is charged more than evaluating the node again would be.
//! And no reuse is free: it is charged in proportion to what it hands out.
//!
//! - A use that builds is the unshared evaluation itself. The `Shared`
//!   node takes no step of its own: without sharing it does not exist.
//! - An evaluated reuse charges `min(weight, build steps)` steps and `size`
//!   outputs, where `size` is the live outputs the build left (counted as
//!   the unshared evaluation counts them) and `weight` is the larger of
//!   `size` and the value's own length (bytes of a string, elements of an
//!   array, attributes of an object; at least 1). The length matters for a
//!   scalar built from many values: `array::join(*[]._id, ',')` leaves no
//!   live outputs, yet every use hands out a string as long as the scan.
//! - A streamed reuse charges, by the time it hands out element `i`,
//!   `min(i, steps the build took to produce elements 1..=i)` steps, and no
//!   outputs: nothing is materialised.
//! - A slot is reused only in the mode it was built in (a node occurrence
//!   is always used in one mode); otherwise the node is evaluated again.
//!
//! Charges are not the build cost replayed: a build's steps include the
//! charges of the slots used inside it, and replaying them multiplies per
//! nesting level (11 nested `_id in *[…]` would cost 6^11 steps).
//!
//! **Memory.** The cache holds at most its share of the evaluation's
//! memory (`QueryLimits::memory.cache`, SEC-1) in bytes, across all slots
//! (the allowance, [`Slots`]). The `Invariant` cells of `eval::join` are
//! reuses too and draw on it; the join's domains, indexes and key sets do
//! not: they have their own allowance, whose rule lives in `eval::join`.
//! A value holds [`held_bytes`]: what its build left alive, or
//! its own length in values (and text) if that is more. An evaluated slot
//! holds its value's bytes, a streamed slot the sum of its elements'. A
//! slot that would exceed the allowance is never cached: every use
//! evaluates the node again, as without sharing, so the allowance never
//! makes a query fail. An evaluated value is a shared pointer, cheap to
//! keep, so it is cached on its first use, and a slot used only once keeps
//! it until the evaluation ends (within the allowance). A streamed build
//! clones every element into a buffer, so streams are buffered lazily:
//!
//! - The first streamed use streams unbuffered, exactly as without sharing.
//!   A shared subquery used once (one outer document, the common Studio
//!   shape) costs no memory.
//! - The second streams again and buffers; it caches only when the stream
//!   ran to its end. A consumer that stops early (`[0]`, a slice) leaves
//!   the buffer unused, and the next use tries again.
//! - Later uses replay the buffer.

mod slots;
mod uses;

pub(crate) use slots::Slots;
pub(crate) use uses::held_bytes;
pub(in crate::eval) use uses::{Built, build, charge_reuse, each, eval, weight};

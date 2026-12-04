//! Correlated subqueries (joins): `*[…]` filters evaluated once per
//! element of an enclosing traversal (`*[_type == "movie" &&
//! references(^._id)]` in a projection). Lowering decorrelates them
//! (`lower::hoist`); this module evaluates the plan.
//!
//! - **Cells** (`cells`, `NodeKind::Invariant`): a predicate subexpression
//!   that reads `^` but not `@` is computed once per filter evaluation (a
//!   [`Frame`](super::scope::Frame)) and reused for every document.
//! - **Hash joins** (`scan`; `document`, `keys`, `record`, `index`, `probe`;
//!   `NodeKind::Indexed`): the filter's domain is recorded once, its
//!   term's hash index over it once, and each evaluation tests only the
//!   documents the keys find, in source order: `O(N + D + E)` once, then
//!   `O(k + c log c)` per evaluation instead of `O(N)`.
//!
//! **Results never change:** a candidate is tested with every conjunct,
//! and a document is skipped only where the scan would have rejected it
//! without evaluating anything that could fail (`lower::hoist::probe`).
//! Checked against the naive evaluation by `tests/it/properties/joins.rs`
//! and `suite_sharing.rs`.
//!
//! **Cost: an indexed filter never charges more steps than its scan**
//! (indexed cost ≤ naive cost, per query). Each `Indexed` slot keeps a
//! credit: the least the scan would have charged that this
//! did not (a document not tested, an `&&` node, a key read again,
//! `document::Tested::saved`). The work it adds (index entries,
//! lookups, merges, a reference walk past its first match) is paid from
//! that credit, checked before the work; what it cannot pay for is not
//! done, and the evaluation tests the domain instead. So for every query,
//! indexed steps ≤ scan steps, and a limit the scan passes the indexed
//! run passes. A key set the index allowance cannot hold is read as the
//! scan reads it: through its `Invariant` cell when sharing made one, its
//! `in` probing the cell's set (`keys`).
//!
//! **Memory never makes a query fail** (the one home of this rule): the
//! domains, indexes and held key sets (`keys`) draw on the index allowance
//! (`QueryLimits::memory.join`), reserved before each addition; what does
//! not fit is not kept (`properties/joins.rs`). None draws on the cache
//! allowance of `eval::reuse`, so sharing never takes a saving away
//! (`properties/sharing_limits.rs`); only the `Invariant` cells, which are
//! reuses, are held there (`cells`).

mod cells;
mod document;
mod index;
mod keys;
mod probe;
mod record;
mod scan;
mod slot;
mod state;
#[cfg(test)]
mod tests;

pub(crate) use cells::eval as invariant;
pub(crate) use cells::filter;
pub(crate) use scan::each as indexed;
pub(crate) use state::Join;

//! Decorrelation, at lowering time, of what a per-element context
//! evaluates again and again:
//!
//! - **Shared** (`share`, `NodeKind::Shared`, `Sharing::On`): an
//!   uncorrelated subquery, below.
//! - **Invariant** (`NodeKind::Invariant`, `Sharing::On`): a filter
//!   predicate's subexpression that reads `^` but not `@`
//!   (`^.cast[].person._ref`), the same for every document of one filter
//!   evaluation, computed once per evaluation (`eval::join`).
//! - **Indexed** (`probe`, `NodeKind::Indexed`, `Indexing::On`): a
//!   per-element `*[…]` filter planned as a hash join: its `@`-only
//!   conjuncts restrict the domain once, its `@`-to-`^` equalities and
//!   `references(^…)` are looked up (`eval::join`). The plan reads only
//!   the predicate, never the query text.
//!
//! Uncorrelated subqueries: a subexpression that scans documents (`*`) but
//! reads no scope, inside a per-element context (a filter predicate, a
//! projection, a `Map`/`FlatMap` body, `order()` keys), has the same value
//! for every element. It is wrapped in `NodeKind::Shared` and evaluated
//! once per evaluation, at first use, instead of once per element (the
//! `InitPlan` of a relational planner): `*[_id in *[_type == "a"]._id]` is
//! O(n) instead of O(n²).
//!
//! **Which scope a node reads** follows the evaluator exactly: a filter
//! predicate, a projection's attributes and pipe-function arguments are
//! evaluated in a scope nested one level (`Scope::nested`); a `Map`/
//! `FlatMap` body is evaluated in the enclosing scope, except that the `@`
//! at the root of its traversal chain is the element (`eval::nodes::traverse`).
//! `@` reads the node's own scope, `^…^` (n carets) the scope n levels up.
//! An impure call may read the scope (`references()` reads `@`) and counts
//! as reading it. A `diff::` selector's predicates run one (`anywhere`) or
//! two (filter) scopes below the call and are walked at that depth; the
//! index of a `$p` bracket runs in the bracket's own scope. The arguments
//! of `| score(…)` keep their own evaluation rules: nothing inside them is
//! shared.
//!
//! Only the outermost qualifying node is shared, and never a bare `*`
//! (scanning is the source's job; nothing would be saved). The shared value
//! is the one the unshared node would produce at that point, computed
//! lazily, so results, errors and short-circuiting are unchanged; only
//! repeated work disappears. O(nodes) at lowering time.

mod probe;
mod reads;
mod share;
#[cfg(test)]
mod tests;
mod walk;

pub(crate) use share::{Hoisting, hoist};

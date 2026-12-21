//! Long sort keys: values whose GROQ sort key is longer than a B-tree
//! index row holds (audit `store/long-sort-key-index`, migration 0043).
//!
//! [`index_ddl`](super::index_ddl) indexes a `jsonb` order key in two
//! partial indexes: the key where it [`fits`], the id where it is
//! [`too_long`]. For a key in the store's
//! [`SortKeyIndexes`](super::SortKeyIndexes), a pushed
//! order whose first key it is reads the two branches with `UNION ALL`
//! ([`split_select`]), which PostgreSQL plans as a Merge Append: the short
//! branch in index order, the few long rows sorted. The two predicates are
//! each other's negation over a never-`NULL` length, so every row is in
//! exactly one branch and the rows and their order are those of one
//! `ORDER BY`. A key without such indexes is never split: unindexed, the
//! split evaluates the document three times per row instead of once.

use liberty_core::KeyColumnBounds;

use super::sql::Term;

/// The longest sort key an `index_ddl` key index holds, in bytes: one
/// home, [`KeyColumnBounds::MAX_SORT_KEY_BYTES`], derived there from the
/// B-tree row size and the `type` and id caps the write path enforces.
const MAX_KEY_BYTES: usize = KeyColumnBounds::MAX_SORT_KEY_BYTES;

/// The length of `e`'s sort key (`liberty_sql.groq_sort_key_bytes`).
fn key_bytes(expression: &str) -> String {
    format!("liberty_sql.groq_sort_key_bytes({expression})")
}

/// The key of the string `text` fits an index row: its two marker bytes and
/// its UTF-8 length (`liberty_sql.utf16_order_bytes` keeps the length).
pub(crate) fn string_fits(text: &str) -> bool {
    text.len() + 2 <= MAX_KEY_BYTES
}

/// The key of `e` fits an index row: the predicate of the key index and of
/// the short branch (PostgreSQL proves a partial index usable only from
/// the same expression).
pub(crate) fn fits(expression: &str) -> String {
    format!("{} <= {MAX_KEY_BYTES}", key_bytes(expression))
}

/// The key of `e` does not fit: the negation of [`fits`].
pub(crate) fn too_long(expression: &str) -> String {
    format!("{} > {MAX_KEY_BYTES}", key_bytes(expression))
}

/// The expression statistics that let PostgreSQL estimate both branches
/// (without them it guesses a third of the rows for each, and reads the
/// long branch with parallel workers).
pub(crate) fn statistics(name: &str, expression: &str) -> String {
    format!(
        "CREATE STATISTICS {name} ON ({}) FROM public.documents",
        key_bytes(expression)
    )
}

/// `SELECT s.id, s.body FROM ((<short>) UNION ALL (<long>)) s ORDER BY …`:
/// the rows of `candidates_sql` and `filter`, split on the length of
/// `operand`'s key, each branch exposing the order terms as `o1`…`on` and
/// ordered by them (PostgreSQL 18 gives a flattened `UNION ALL` branch with
/// a `WHERE` no index order, so a Merge Append needs presorted branches).
/// `O(terms)`.
pub(crate) fn split_select(
    candidates_sql: &str,
    filter: &str,
    terms: &[Term],
    operand: &str,
) -> String {
    let columns: Vec<String> = terms
        .iter()
        .enumerate()
        .map(|(i, term)| format!(", {} AS o{}", term.expression, i + 1))
        .collect();
    let columns = columns.concat();
    let order: Vec<String> = terms
        .iter()
        .enumerate()
        .map(|(i, term)| term.spell(&format!("o{}", i + 1)))
        .collect();
    let order = order.join(", ");
    let branch = |predicate: String| {
        format!(
            "(SELECT d.id, d.body::text AS body{columns} {candidates_sql}{filter} \
             AND {predicate} ORDER BY {order})"
        )
    };
    format!(
        "SELECT s.id, s.body FROM ({} UNION ALL {}) s ORDER BY {order}",
        branch(fits(operand)),
        branch(too_long(operand)),
    )
}

//! `CREATE INDEX` text byte-identical to the planner's expressions
//! (task R2).
//!
//! The expression comes from the planner's own functions
//! (`view::operand`, `order::sql::order_expression`, `long_key`'s
//! predicates) over the row as index expressions spell it (`(body::jsonb)`
//! for the virtual `doc`, `idx` for the shadow), so a change to the
//! planner's expressions changes the indexes with it.
//! `EXPLAIN` tests in `tests/it/query/plans/pushdown.rs` and
//! `tests/it/query/plans/long_key.rs` check that PostgreSQL uses them.

use liberty_groq::{AttrPath, Direction, OrderKey};

use super::super::explain::is_descending;
use super::super::ident::is_identifier;
use super::super::view::{INDEXED, Operand, operand};
use super::long_key::{fits, statistics, too_long};
use super::sql::{Term, order_expression};
use crate::perspective::Shape;

/// Suffix of the index of a `jsonb` key's long values.
pub(crate) const LONG_SUFFIX: &str = "_long";

/// Suffix of the statistics of a `jsonb` key's length.
pub(crate) const STATISTICS_SUFFIX: &str = "_bytes";

/// PostgreSQL's longest identifier (`NAMEDATALEN - 1`); it truncates a
/// longer one, so two names could collide.
const MAX_NAME: usize = 63;

/// The indexes of one order key, from [`index_ddl`]: the statements that
/// create them, and the key the store's
/// [`SortKeyIndexes`](super::SortKeyIndexes) is built from (the one way to
/// tell the planner which indexes exist, and which are split).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortKeyIndex {
    path: AttrPath,
    direction: Direction,
    split: bool,
    statements: Vec<String>,
}

impl SortKeyIndex {
    /// The statements, in order: run them all, each outside a transaction
    /// (the indexes are built without blocking writes).
    pub fn statements(&self) -> &[String] {
        &self.statements
    }

    /// The indexed key's path.
    pub(crate) fn path(&self) -> &AttrPath {
        &self.path
    }

    /// The direction the key is indexed in: the one order it serves
    /// without sorting ties (the id after it is ascending).
    pub(crate) fn direction(&self) -> Direction {
        self.direction
    }

    /// Whether the indexes are split, which queries must know to read
    /// both; `false` for a column key (one index, read directly).
    pub(crate) fn is_split(&self) -> bool {
        self.split
    }
}

/// The indexes that serve a type-filtered list ordered by `key`
/// (`*[_type == $t] | order(key)`) in the raw and published perspectives:
/// `CREATE INDEX name ON documents (dataset_id, type, <key>, id)`; for a
/// `jsonb` attribute (a key of any length) instead the split of
/// [`long_key`](super::long_key): `name` where the key fits, `name_long`
/// on `(dataset_id, type, id)` where it does not, and the statistics
/// `name_bytes` of the key's length. Queries order by the key in SQL, and
/// read a split key's two indexes, only when the store's
/// [`SortKeyIndexes`](super::SortKeyIndexes) is built from the result.
/// `None` when `name` (with its suffixes) is not an identifier PostgreSQL
/// keeps whole, or the key cannot be pushed.
pub fn index_ddl(name: &str, key: &OrderKey) -> Option<SortKeyIndex> {
    if !is_identifier(name) || name.len() + STATISTICS_SUFFIX.len() > MAX_NAME {
        return None;
    }
    let operand = operand(&Shape::Raw, INDEXED, key.path.keys())?;
    let long = match &operand {
        Operand::Json(e) => Some(e.clone()),
        Operand::Ascii(_) | Operand::Text(_) => None,
    };
    let term = Term {
        expression: order_expression(operand),
        descending: is_descending(key),
    };
    let ordered = format!(
        "CREATE INDEX CONCURRENTLY {name} ON public.documents (dataset_id, type, {}, id)",
        term.spell(&term.expression)
    );
    let statements = match &long {
        None => vec![ordered],
        Some(e) => vec![
            format!("{ordered} WHERE {}", fits(e)),
            format!(
                "CREATE INDEX CONCURRENTLY {name}{LONG_SUFFIX} ON public.documents (dataset_id, type, id) \
                 WHERE {}",
                too_long(e)
            ),
            statistics(&format!("{name}{STATISTICS_SUFFIX}"), e),
        ],
    };
    Some(SortKeyIndex {
        path: key.path.clone(),
        direction: key.direction,
        split: long.is_some(),
        statements,
    })
}

#[cfg(test)]
mod tests {
    use liberty_core::KeyColumnBounds;
    use liberty_groq::{AttrPath, Direction, Key, OrderKey};

    use super::index_ddl;

    fn key(names: &[&str], descending: bool) -> OrderKey {
        OrderKey {
            path: AttrPath::new(names.iter().map(|k| Key::from(*k)).collect()),
            direction: if descending {
                Direction::Desc
            } else {
                Direction::Asc
            },
        }
    }

    #[test]
    fn spells_the_planner_expressions_over_body() {
        let bytes = "liberty_sql.groq_sort_key_bytes(((body::jsonb) -> 'title'))";
        let max = KeyColumnBounds::MAX_SORT_KEY_BYTES;
        assert_eq!(
            index_ddl("by_title", &key(&["title"], false)).map(|index| index.statements),
            Some(vec![
                format!(
                    "CREATE INDEX CONCURRENTLY by_title ON public.documents (dataset_id, type, \
                     liberty_sql.groq_sort_key_exact(((body::jsonb) -> 'title')), id) \
                     WHERE {bytes} <= {max}"
                ),
                format!(
                    "CREATE INDEX CONCURRENTLY by_title_long ON public.documents (dataset_id, type, id) \
                     WHERE {bytes} > {max}"
                ),
                format!("CREATE STATISTICS by_title_bytes ON ({bytes}) FROM public.documents"),
            ])
        );
        assert_eq!(
            index_ddl("by_upd", &key(&["_updatedAt"], true)).map(|index| index.statements),
            Some(vec![
                "CREATE INDEX CONCURRENTLY by_upd ON public.documents \
                 (dataset_id, type, ((idx ->> '_updatedAt') COLLATE \"C\") DESC, id)"
                    .to_owned()
            ])
        );
        assert_eq!(index_ddl("x; DROP", &key(&["title"], false)), None);
        assert_eq!(index_ddl("ok", &key(&["a-b"], false)), None);
        assert_eq!(index_ddl(&"n".repeat(58), &key(&["title"], false)), None);
        assert!(index_ddl(&"n".repeat(57), &key(&["title"], false)).is_some());
    }
}

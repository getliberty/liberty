//! Which orders an index reads in order: the planner pushes `ORDER BY`
//! (and with it `LIMIT`) only on such an index-driven path (decision
//! 2026-12-04 GROQ pushdown, I4). There PostgreSQL reads the rows the
//! page needs, the positions the evaluator charges; without an index it
//! would sort every candidate uncharged, so the order stays with the
//! evaluator, which sorts and charges it.
//!
//! Index-driven, by the first order key (later keys only break its ties,
//! an Incremental Sort over presorted rows):
//! - none: scan order, the presented id (the primary key, or
//!   `documents_base` in an overlay);
//! - `_id`: the same column;
//! - `_updatedAt` in a scan of one type: `documents_type_upd` (0007);
//!   descending across types: `documents_upd` (0109);
//! - none or `_id` in an overlay scan of one type: `documents_type_base`
//!   (0050) reads the type in `base_id` order;
//! - a key of the store's [`SortKeyIndexes`] (its
//!   [`index_ddl`](super::index_ddl) indexes) in a scan of one type, in
//!   the direction the index was built for.
//!
//! **Ties.** Each index ends in an ascending id. When it differs from
//! the presented id (e.g. `documents_upd` ends in `base_id` for overlay
//! pages, but raw pages use `id`), PostgreSQL sorts within each tie.
//! A registry key is matched with its direction, so its index is never
//! read backwards (a descending id, every tie group sorted). `_updatedAt`
//! ascending does read `documents_type_upd` backwards: PostgreSQL sorts
//! each group of equal `_updatedAt` by id (an Incremental Sort), bounded
//! by the largest such group, not the scan (audit row
//! `store/updated-asc-tie-sort`).

use std::sync::Arc;

use liberty_groq::{AttrPath, CompareOp, Constraint, Direction, OrderKey, Scalar};

use super::super::explain::is_descending;
use super::index_ddl::SortKeyIndex;

/// The order keys whose [`index_ddl`](super::index_ddl) indexes exist,
/// and which of them are split ([`long_key`](super::long_key)). Cheap to
/// clone.
#[derive(Debug, Clone, Default)]
pub struct SortKeyIndexes(Arc<[Indexed]>);

/// One indexed order key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Indexed {
    path: AttrPath,
    direction: Direction,
    split: bool,
}

impl SortKeyIndexes {
    /// The keys of `indexes`, each created from its
    /// [`SortKeyIndex::statements`].
    pub fn new<'a>(indexes: impl IntoIterator<Item = &'a SortKeyIndex>) -> Self {
        Self(
            indexes
                .into_iter()
                .map(|index| Indexed {
                    path: index.path().clone(),
                    direction: index.direction(),
                    split: index.is_split(),
                })
                .collect(),
        )
    }

    /// Whether a scan of `constraints` ordered first by `key` can read
    /// split indexes: `key` is split-indexed in its direction and the scan
    /// is of one type (the indexes lead with `(dataset_id, type)`).
    /// `O(indexes + constraints)`.
    pub(crate) fn serve(&self, key: &OrderKey, constraints: &[Constraint]) -> bool {
        self.find(key).is_some_and(|indexed| indexed.split) && one_type(constraints)
    }

    /// Whether `key` has an index a scan of `constraints` reads in order.
    fn orders(&self, key: &OrderKey, constraints: &[Constraint]) -> bool {
        self.find(key).is_some() && one_type(constraints)
    }

    /// Whether `path` has an index, in either direction: equality reads it
    /// in both.
    pub(crate) fn covers(&self, path: &AttrPath) -> bool {
        self.0.iter().any(|indexed| indexed.path == *path)
    }

    fn find(&self, key: &OrderKey) -> Option<&Indexed> {
        self.0
            .iter()
            .find(|indexed| indexed.path == key.path && indexed.direction == key.direction)
    }
}

/// Whether the rows of a scan of `constraints` can be read in `order`
/// through an index (the module's list). `O(indexes + constraints)`.
pub(crate) fn index_driven(
    order: &[OrderKey],
    constraints: &[Constraint],
    indexes: &SortKeyIndexes,
) -> bool {
    let Some(first) = order.first() else {
        return true;
    };
    match first.path.keys() {
        [key] if key.as_str() == "_id" => true,
        [key] if key.as_str() == "_updatedAt" => is_descending(first) || one_type(constraints),
        _ => indexes.orders(first, constraints),
    }
}

/// Whether a constraint limits the scan to one type: `_type == "t"` or
/// `_type in ["t"]`.
fn one_type(constraints: &[Constraint]) -> bool {
    constraints.iter().any(|constraint| match constraint {
        Constraint::TypeIn(names) => names.len() == 1,
        Constraint::Compare {
            path,
            op: CompareOp::Eq,
            value: Scalar::String(_),
        } => matches!(path.keys(), [key] if key.as_str() == "_type"),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_groq::{AttrPath, CompareOp, Constraint, Direction, Key, OrderKey, Scalar};

    use super::{SortKeyIndexes, index_driven};
    use crate::pushdown::index_ddl;

    fn path(key: &str) -> AttrPath {
        AttrPath::new(vec![Key::from(key)])
    }

    fn key(name: &str) -> OrderKey {
        OrderKey {
            path: path(name),
            direction: Direction::Desc,
        }
    }

    fn types(names: &[&str]) -> Constraint {
        Constraint::TypeIn(names.iter().map(|name| Arc::from(*name)).collect())
    }

    fn indexes() -> SortKeyIndexes {
        let index = |name: &str| index_ddl(name, &key(name)).unwrap();
        SortKeyIndexes::new(&[index("title"), index("_createdAt")])
    }

    #[test]
    fn serves_split_keys_of_one_type_scans() {
        let indexes = indexes();
        let type_is = Constraint::Compare {
            path: path("_type"),
            op: CompareOp::Eq,
            value: Scalar::String(Arc::from("t")),
        };
        assert!(indexes.serve(&key("title"), &[types(&["t"])]));
        assert!(indexes.serve(&key("title"), &[type_is]));
        assert!(!indexes.serve(&key("title"), &[types(&["t", "u"])]));
        assert!(!indexes.serve(&key("title"), &[]));
        assert!(!indexes.serve(&key("n"), &[types(&["t"])]));
        // A column key is one index, never split.
        assert!(!indexes.serve(&key("_createdAt"), &[types(&["t"])]));
    }

    #[test]
    fn only_index_read_orders_are_index_driven() {
        let (indexes, one, two) = (indexes(), [types(&["t"])], [types(&["t", "u"])]);
        let driven = |order: &[OrderKey], constraints: &[Constraint]| {
            index_driven(order, constraints, &indexes)
        };
        assert!(driven(&[], &[]));
        assert!(driven(&[key("_id"), key("title")], &[]));
        assert!(driven(&[key("_updatedAt")], &one));
        assert!(driven(&[key("_updatedAt")], &two));
        assert!(driven(&[key("_updatedAt")], &[]));
        assert!(driven(&[key("title"), key("n")], &one));
        assert!(driven(&[key("_createdAt")], &one));
        assert!(!driven(&[key("title")], &[]));
        assert!(!driven(&[key("n")], &one));
        assert!(!driven(&[key("n"), key("_id")], &one));
        let none = SortKeyIndexes::default();
        assert!(!index_driven(&[key("title")], &one, &none));
        assert!(index_driven(&[key("_updatedAt")], &one, &none));
    }

    /// The indexes are built descending with an ascending `id`: an
    /// ascending order would read them backwards with a descending `id`,
    /// and PostgreSQL would sort every tie (all the missing values, say).
    #[test]
    fn a_registry_key_serves_only_its_own_direction() {
        let (indexes, one) = (indexes(), [types(&["t"])]);
        let asc = |name: &str| OrderKey {
            direction: Direction::Asc,
            ..key(name)
        };
        assert!(!index_driven(&[asc("_updatedAt")], &[], &indexes));
        assert!(index_driven(&[asc("_updatedAt")], &one, &indexes));
        assert!(!index_driven(&[asc("title")], &one, &indexes));
        assert!(!index_driven(&[asc("_createdAt")], &one, &indexes));
        assert!(!indexes.serve(&asc("title"), &one));
        assert!(indexes.serve(&key("title"), &one));
    }
}

//! `OrderKey`s → `ORDER BY`, ending with the presented id (task R2).
//!
//! GROQ's `order()` is a stable sort by `total_compare` over the scan
//! order (ascending presented `_id`), so the SQL order is the keys, then
//! the presented id ascending, also for descending keys. ASCII system
//! attributes sort as text in byte order, `_type` and `_rev` by
//! [`utf16_order`], and any other attribute by
//! `liberty_sql.groq_sort_key_exact`, the byte image of `total_compare`
//! (both property-tested in `tests/it/query/sort_key.rs`), which parses the
//! document once per row where the inlined `groq_sort_key` parsed it two or
//! three times (migration 0041). `O(keys)`.

use liberty_groq::OrderKey;

use super::super::explain::is_descending;
use super::super::view::{Operand, ScanView};

/// One `ORDER BY` term: its expression and whether it descends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Term {
    pub(crate) expression: String,
    pub(crate) descending: bool,
}

impl Term {
    /// `expression[ DESC]`, `expression` standing for this term's (a
    /// subquery column that exposes it).
    pub(crate) fn spell(&self, expression: &str) -> String {
        let direction = if self.descending { " DESC" } else { "" };
        format!("{expression}{direction}")
    }
}

/// A pushed order: the keys' terms, then the presented id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Order {
    pub(crate) terms: Vec<Term>,
    /// The `jsonb` operand of the first key, when it is one: its
    /// `index_ddl` indexes, if any, are split on the key's length
    /// ([`long_key`](super::long_key)).
    pub(crate) long_key: Option<String>,
}

impl Order {
    /// Scan order: the presented id alone.
    pub(crate) fn scan(view: &ScanView) -> Self {
        Self {
            terms: vec![Term {
                expression: view.scan_order(),
                descending: false,
            }],
            long_key: None,
        }
    }

    /// The `ORDER BY` list over the candidate row.
    pub(crate) fn sql(&self) -> String {
        let terms: Vec<String> = self.terms.iter().map(|t| t.spell(&t.expression)).collect();
        terms.join(", ")
    }
}

/// The order of `keys` under `view`, or `None` when a key cannot be pushed
/// (then the evaluator sorts).
pub(crate) fn order_by(keys: &[OrderKey], view: &ScanView) -> Option<Order> {
    let mut long_key = None;
    let mut terms = Vec::with_capacity(keys.len() + 1);
    for (i, key) in keys.iter().enumerate() {
        let operand = view.operand(&key.path)?;
        if let (0, Operand::Json(e)) = (i, &operand) {
            long_key = Some(e.clone());
        }
        terms.push(Term {
            expression: order_expression(operand),
            descending: is_descending(key),
        });
    }
    terms.append(&mut Order::scan(view).terms);
    Some(Order { terms, long_key })
}

/// The order expression of an operand: ASCII text as is (byte order),
/// other text through [`utf16_order`], `jsonb` through
/// `liberty_sql.groq_sort_key_exact` (also used by
/// [`index_ddl`](super::index_ddl)).
pub(crate) fn order_expression(operand: Operand) -> String {
    match operand {
        Operand::Ascii(column) => column,
        Operand::Text(column) => utf16_order(&column),
        Operand::Json(e) => format!("liberty_sql.groq_sort_key_exact({e})"),
    }
}

/// A text expression as bytes whose order is GROQ string order (UTF-16
/// code units, `liberty_value::compare_utf16`): the one SQL spelling of
/// string order outside the sort key.
pub(crate) fn utf16_order(text: &str) -> String {
    format!("liberty_sql.utf16_order_bytes({text})")
}

#[cfg(test)]
mod tests {
    use liberty_core::Perspective;
    use liberty_groq::{AttrPath, Direction, Key, OrderKey};

    use super::order_by;
    use crate::documents::ReadAccess;
    use crate::pushdown::view::ScanView;

    fn key(name: &str, descending: bool) -> OrderKey {
        OrderKey {
            path: AttrPath::new(vec![Key::from(name)]),
            direction: if descending {
                Direction::Desc
            } else {
                Direction::Asc
            },
        }
    }

    #[test]
    fn keys_then_presented_id() {
        let drafts = ScanView::new(1, &Perspective::Drafts, ReadAccess::All);
        let both = order_by(&[key("_updatedAt", true), key("title", false)], &drafts).unwrap();
        assert_eq!(
            both.sql(),
            "((d.idx ->> '_updatedAt') COLLATE \"C\") DESC, \
             liberty_sql.groq_sort_key_exact((d.doc -> 'title')), d.base_id"
        );
        assert_eq!(both.long_key, None);
        assert_eq!(order_by(&[key("a b", false)], &drafts), None);
        let by_type = order_by(&[key("_type", false)], &drafts).unwrap();
        assert_eq!(
            by_type.sql(),
            "liberty_sql.utf16_order_bytes(d.type), d.base_id"
        );
        assert_eq!(
            order_by(&[key("title", true)], &drafts).unwrap().long_key,
            Some("(d.doc -> 'title')".to_owned())
        );
    }
}

//! The optional indexes of `documents` an operator chooses
//! ([`DocumentIndex`]) and the conditions through which a scan reads the
//! ones that exist ([`DocumentIndexes`]).
//!
//! A sort-key index ([`index_ddl`](super::index_ddl)) serves its attribute
//! three ways: `order()` in its direction, a slice of that order, and, in
//! either direction, equality. PostgreSQL reads it for an equality only
//! when the statement compares the indexed expression itself, so
//! [`DocumentIndexes::conditions`] adds that comparison next to the exact
//! one. Added conditions are implied by the request's constraints: they
//! never drop a row, and an index that is gone only costs time.

use std::fmt;
use std::str::FromStr;

use liberty_groq::{AttrPath, CompareOp, Constraint, Direction, Key, OrderKey, Scalar};

use super::explain::is_descending;
use super::ident::is_identifier;
use super::literal::json_literal;
use super::order::{SortKeyIndexes, fits, index_ddl, order_expression, string_fits};
use super::planner::{Bind, Binds};
use super::view::{Operand, ScanView};

/// An optional index of `documents`, written as GROQ writes what it serves:
/// `slug.current`, `publishedAt desc` or `references()`.
#[derive(Debug, Clone, PartialEq)]
pub enum DocumentIndex {
    /// Equality on the attribute, and `order()` by it in this direction.
    Attribute(OrderKey),
    /// `references(…)`.
    References,
}

/// A text that names no [`DocumentIndex`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidDocumentIndex {
    /// Not one of the forms.
    #[error(
        "{0:?} is not an index: write an attribute path of letters, digits and `_` \
         (`slug.current`), optionally with `asc` or `desc`, or `references()`"
    )]
    Syntax(String),
    /// The attribute has an index in every database.
    #[error("{0} is always indexed")]
    BuiltIn(String),
}

const REFERENCES: &str = "references()";

/// The attributes the schema's own indexes and columns serve.
const BUILT_IN: [&str; 4] = ["_id", "_type", "_rev", "_updatedAt"];

impl FromStr for DocumentIndex {
    type Err = InvalidDocumentIndex;

    fn from_str(text: &str) -> Result<Self, InvalidDocumentIndex> {
        let syntax = || InvalidDocumentIndex::Syntax(text.to_owned());
        let mut words = text.split_whitespace();
        let path = words.next().ok_or_else(syntax)?;
        let direction = words.next();
        if words.next().is_some() {
            return Err(syntax());
        }
        if path == REFERENCES && direction.is_none() {
            return Ok(Self::References);
        }
        let direction = match direction {
            None | Some("asc") => Direction::Asc,
            Some("desc") => Direction::Desc,
            Some(_) => return Err(syntax()),
        };
        if BUILT_IN.contains(&path) {
            return Err(InvalidDocumentIndex::BuiltIn(path.to_owned()));
        }
        if !path.split('.').all(is_identifier) {
            return Err(syntax());
        }
        let path = AttrPath::new(path.split('.').map(Key::from).collect());
        Ok(Self::Attribute(OrderKey { path, direction }))
    }
}

impl fmt::Display for DocumentIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Attribute(key) = self else {
            return f.write_str(REFERENCES);
        };
        for (at, step) in key.path.keys().iter().enumerate() {
            let dot = if at == 0 { "" } else { "." };
            write!(f, "{dot}{}", step.as_str())?;
        }
        f.write_str(if is_descending(key) { " desc" } else { " asc" })
    }
}

/// The optional indexes a database has. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct DocumentIndexes {
    pub(crate) sort_keys: SortKeyIndexes,
    references: bool,
}

impl From<SortKeyIndexes> for DocumentIndexes {
    fn from(sort_keys: SortKeyIndexes) -> Self {
        Self {
            sort_keys,
            references: false,
        }
    }
}

impl<'a> FromIterator<&'a DocumentIndex> for DocumentIndexes {
    fn from_iter<I: IntoIterator<Item = &'a DocumentIndex>>(indexes: I) -> Self {
        let mut references = false;
        let mut sort_keys = Vec::new();
        for index in indexes {
            match index {
                DocumentIndex::References => references = true,
                // Only what the index is over matters here, not its name.
                DocumentIndex::Attribute(key) => sort_keys.extend(index_ddl("i", key)),
            }
        }
        Self {
            sort_keys: SortKeyIndexes::new(&sort_keys),
            references,
        }
    }
}

impl DocumentIndexes {
    /// Appends the [`conditions`](Self::conditions) to the `WHERE` clause
    /// `filter`: implied by the constraints, so neither its rows nor its
    /// exactness change.
    pub(crate) fn narrow(
        &self,
        filter: &mut String,
        constraints: &[Constraint],
        view: &ScanView,
        binds: &mut Binds,
    ) {
        for condition in self.conditions(constraints, view, binds) {
            filter.push_str(" AND ");
            filter.push_str(&condition);
        }
    }

    /// The conditions on the candidate row through which PostgreSQL can
    /// read an index for `constraints` (a conjunction), each implied by
    /// it. `O(size of the constraints * indexes)`.
    fn conditions(
        &self,
        constraints: &[Constraint],
        view: &ScanView,
        binds: &mut Binds,
    ) -> Vec<String> {
        constraints
            .iter()
            .flat_map(|constraint| match constraint {
                Constraint::And(parts) => self.conditions(parts, view, binds),
                Constraint::References(ids) => self.referencing(ids, view, binds),
                other => self.equal(other, view, binds),
            })
            .collect()
    }

    /// `path == a`, or `path == a || path == b || …`, through the sort-key
    /// index of `path`.
    fn equal(&self, constraint: &Constraint, view: &ScanView, binds: &mut Binds) -> Vec<String> {
        let Some((path, values)) = one_of(constraint) else {
            return Vec::new();
        };
        let indexed = self.sort_keys.covers(path) && values.iter().all(|value| indexable(value));
        let (true, Some(Operand::Json(e))) = (indexed, view.operand(path)) else {
            return Vec::new();
        };
        let fits = fits(&e);
        let mut key_of = |value| order_expression(Operand::Json(json_literal(value, binds)));
        let keys: Vec<String> = values.into_iter().map(&mut key_of).collect();
        let key = order_expression(Operand::Json(e));
        let equal = match keys.as_slice() {
            [one] => format!("{key} = {one}"),
            many => format!("{key} = ANY(ARRAY[{}])", many.join(", ")),
        };
        vec![fits, equal]
    }

    /// `references(ids)` through the hashes of `liberty_sql.document_refs`.
    fn referencing(
        &self,
        ids: &[std::sync::Arc<str>],
        view: &ScanView,
        binds: &mut Binds,
    ) -> Vec<String> {
        if !self.references {
            return Vec::new();
        }
        let dataset = binds.push(Bind::Int(view.dataset_id()));
        let hashes: Vec<String> = ids
            .iter()
            .map(|id| {
                let id = binds.push(Bind::Text(id.to_string()));
                format!("hashtextextended({id}::text, {dataset}::int4)")
            })
            .collect();
        vec![format!(
            "liberty_sql.document_refs(d.dataset_id, d.body) && ARRAY[{}]::bigint[]",
            hashes.join(", ")
        )]
    }
}

/// The values `constraint` says one attribute equals one of.
fn one_of(constraint: &Constraint) -> Option<(&AttrPath, Vec<&Scalar>)> {
    match constraint {
        Constraint::Compare {
            path,
            op: CompareOp::Eq,
            value,
        } => Some((path, vec![value])),
        Constraint::Or(parts) => {
            let mut parts = parts.iter().map(one_of);
            let (path, mut values) = parts.next()??;
            for part in parts {
                let (other, more) = part?;
                if other != path {
                    return None;
                }
                values.extend(more);
            }
            Some((path, values))
        }
        _ => None,
    }
}

/// Whether every row equal to `value` is in the key index: a null is also
/// a missing attribute, and a long string is in the other half of the split.
fn indexable(value: &Scalar) -> bool {
    match value {
        Scalar::Null => false,
        Scalar::Bool(_) => true,
        Scalar::Number(n) => n.is_finite(),
        Scalar::String(text) => string_fits(text),
    }
}

#[cfg(test)]
mod tests {
    use super::{DocumentIndex, InvalidDocumentIndex};

    #[test]
    fn an_index_is_written_as_groq_writes_what_it_serves() {
        for (text, canonical) in [
            ("slug.current", "slug.current asc"),
            ("publishedAt  desc", "publishedAt desc"),
            ("references()", "references()"),
            ("references", "references asc"),
        ] {
            let index: DocumentIndex = text.parse().unwrap();
            assert_eq!(index.to_string(), canonical);
            assert_eq!(canonical.parse(), Ok(index));
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for text in [
            "",
            "a-b",
            "a..b",
            "a up",
            "a desc x",
            "a'); DROP TABLE x;--",
            "a[0]",
        ] {
            let refused = text.parse::<DocumentIndex>().unwrap_err();
            assert_eq!(refused, InvalidDocumentIndex::Syntax(text.to_owned()));
        }
        let refused = "_updatedAt desc".parse::<DocumentIndex>().unwrap_err();
        assert_eq!(refused.to_string(), "_updatedAt is always indexed");
    }
}

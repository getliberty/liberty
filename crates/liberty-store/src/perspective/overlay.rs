//! The perspective overlay in Rust (reference semantics): which stored
//! rows win per base id under a perspective (task R2).
//!
//! This is the definition the overlay SQL (`pushdown::view`) mirrors and
//! is property-tested against (`tests/it/query/overlay_sql.rs`,
//! `pushdown_props.rs`):
//!
//! 1. visibility first: rows the caller may not read do not exist;
//! 2. `raw`: every row; `published`: rows whose id is a published id;
//! 3. an overlay: among the rows of the variants it reads, the
//!    best-ranked per base id wins, and a winner with
//!    `_system.delete == true` hides the document;
//! 4. winners are presented ([`present`](super::present)) and returned in
//!    scan order, ascending presented `_id` in code point order.

use liberty_core::{DocumentId, DocumentVariant, Perspective};
use liberty_groq::Value;

use super::rank::Shape;
use crate::documents::ReadAccess;
use crate::error::StoreError;

/// A visible row that the perspective reads.
struct Candidate {
    /// Presented `_id`: the stored id, or the base id in an overlay.
    presented: String,
    rank: usize,
    stored_id: String,
    doc: Value,
}

/// The documents `perspective` presents to a caller with `access`, given
/// every stored document of a dataset (any order), in scan order.
/// `O(n log n)` time, `O(n)` space.
pub fn overlay(
    stored: Vec<Value>,
    perspective: &Perspective,
    access: &ReadAccess,
) -> Result<Vec<Value>, StoreError> {
    overlay_with_shape(stored, &Shape::of(perspective), access)
}

/// Same as [`overlay`], using a pre-compiled [`Shape`].
pub(crate) fn overlay_with_shape(
    stored: Vec<Value>,
    shape: &Shape,
    access: &ReadAccess,
) -> Result<Vec<Value>, StoreError> {
    let mut candidates = Vec::with_capacity(stored.len());
    for doc in stored {
        let stored_id = doc
            .as_object()
            .and_then(|object| object.get("_id"))
            .and_then(Value::as_str)
            .ok_or_else(|| StoreError::InvalidDocument {
                id: String::new(),
                reason: "a stored document has no string `_id`".to_owned(),
            })?
            .to_owned();
        if !access.allows_doc(&stored_id, &doc)? {
            continue;
        }
        let parse = || {
            stored_id
                .parse::<DocumentId>()
                .map_err(|error| StoreError::InvalidDocument {
                    id: stored_id.clone(),
                    reason: error.to_string(),
                })
        };
        // `raw` presents ids as stored, so it needs no id parse.
        let (presented, rank) = match shape {
            Shape::Raw => (stored_id.clone(), 0),
            Shape::Published if *parse()?.variant() == DocumentVariant::Published => {
                (stored_id.clone(), 0)
            }
            Shape::Published => continue,
            Shape::Overlay(ranks) => {
                let id = parse()?;
                match ranks.rank(id.variant()) {
                    Some(rank) => (id.base().to_owned(), rank),
                    None => continue,
                }
            }
        };
        candidates.push(Candidate {
            presented,
            rank,
            stored_id,
            doc,
        });
    }
    candidates.sort_unstable_by(|a, b| a.presented.cmp(&b.presented).then(a.rank.cmp(&b.rank)));
    candidates.dedup_by(|later, first| later.presented == first.presented);
    candidates
        .into_iter()
        .filter(|winner| !matches!(shape, Shape::Overlay(_)) || !deleted(&winner.doc))
        .map(|winner| shape.present(&winner.stored_id, winner.doc))
        .collect()
}

/// `_system.delete == true` (a version that deletes its document).
fn deleted(doc: &Value) -> bool {
    doc.as_object()
        .and_then(|object| object.get("_system"))
        .and_then(Value::as_object)
        .and_then(|system| system.get("delete"))
        == Some(&Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use liberty_core::Perspective;
    use liberty_groq::Value;
    use serde_json::json;

    use super::overlay;
    use crate::documents::ReadAccess;

    fn docs() -> Vec<Value> {
        [
            json!({"_id": "versions.rA.a", "v": "rA"}),
            json!({"_id": "drafts.a", "v": "draft"}),
            json!({"_id": "a", "v": "pub"}),
            json!({"_id": "b", "v": "pub"}),
            json!({"_id": "versions.rA.b", "_system": {"delete": true}}),
            json!({"_id": "_.releases.rA", "v": "release"}),
        ]
        .into_iter()
        .map(Value::from)
        .collect()
    }

    fn ids(perspective: &str, access: &ReadAccess) -> Vec<(String, String)> {
        let perspective = perspective.parse::<Perspective>().unwrap();
        overlay(docs(), &perspective, access)
            .unwrap()
            .iter()
            .map(|doc| {
                let doc = doc.to_json();
                (
                    doc["_id"].as_str().unwrap().to_owned(),
                    doc["v"].as_str().unwrap_or("-").to_owned(),
                )
            })
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn perspectives_pick_their_winners() {
        assert_eq!(
            ids("published", &ReadAccess::All),
            pairs(&[("_.releases.rA", "release"), ("a", "pub"), ("b", "pub")])
        );
        assert_eq!(
            ids("drafts", &ReadAccess::All),
            pairs(&[("_.releases.rA", "release"), ("a", "draft"), ("b", "pub")])
        );
        // rA wins for `a`; its deleting version hides `b`.
        assert_eq!(
            ids("rA,drafts", &ReadAccess::All),
            pairs(&[("_.releases.rA", "release"), ("a", "rA")])
        );
        assert_eq!(
            ids("rA,drafts", &ReadAccess::PublicRootIds),
            pairs(&[("a", "pub"), ("b", "pub")])
        );
        assert_eq!(ids("raw", &ReadAccess::Nothing), pairs(&[]));
        assert_eq!(ids("raw", &ReadAccess::All).len(), 6);
    }
}

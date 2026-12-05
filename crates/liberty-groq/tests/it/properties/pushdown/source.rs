//! The pushing source, the documents every pushdown test reads, and the
//! runners comparing outcomes as text.

use std::cmp::Ordering;

use liberty_core::Limits;
use liberty_groq::{
    Direction, DocumentSource, Guarantee, MemorySource, OrderKey, Residual, Scan, ScanRequest,
    SourceError, Value, total_compare,
};
use serde_json::json;

use crate::harness::Run;

/// Applies every constraint of a request, its order (a stable sort of
/// scan order by `total_compare`), and its slice when the request has no
/// residual: what an exact pushing source (PostgreSQL) may do.
pub(super) struct Pushing(pub(super) MemorySource);

impl DocumentSource for Pushing {
    fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        let mut kept: Vec<Value> = self
            .0
            .documents()
            .iter()
            .filter(|doc| request.constraints.iter().all(|c| c.matches(doc)))
            .cloned()
            .collect();
        kept.sort_by(|a, b| ordering(&request.order, a, b));
        let exact = request.residual == Residual::None;
        let (docs, guarantee) = match request.slice {
            Some(slice) if exact => {
                let docs = kept
                    .into_iter()
                    .skip(slice.start)
                    .take(slice.end.saturating_sub(slice.start))
                    .collect();
                (docs, Guarantee::Exact)
            }
            _ if exact => (kept, Guarantee::FilteredOrdered),
            _ => (kept, Guarantee::Ordered),
        };
        Ok(Scan {
            docs: Box::new(docs.into_iter().map(Ok)),
            guarantee,
        })
    }

    fn get(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        self.0.get(ids)
    }
}

/// `a` against `b` by the order keys, lexicographically; a missing value
/// is null.
fn ordering(order: &[OrderKey], a: &Value, b: &Value) -> Ordering {
    order
        .iter()
        .map(|key| {
            let (a, b) = (key.path.get(a), key.path.get(b));
            let ordering = total_compare(a.unwrap_or(&Value::Null), b.unwrap_or(&Value::Null));
            match key.direction {
                Direction::Asc => ordering,
                Direction::Desc => ordering.reverse(),
            }
        })
        .find(|ordering| ordering.is_ne())
        .unwrap_or(Ordering::Equal)
}

pub(super) fn documents() -> MemorySource {
    MemorySource::new(
        [
            json!({"_id": "a1", "_type": "a", "n": 1, "s": "a", "o": {"k": 1}, "arr": [1, 2]}),
            json!({"_id": "a2", "_type": "a", "n": 2, "s": "b", "o": {"k": "1"}}),
            json!({"_id": "a3", "_type": "a", "n": "1", "s": null, "o": null, "arr": []}),
            json!({"_id": "b1", "_type": "b", "n": 1.5, "s": "a b", "r": {"_ref": "a1"}}),
            json!({"_id": "b2", "_type": "b", "n": true, "o": {"k": 2}, "arr": "x"}),
            json!({"_id": "c1", "_type": null, "n": null}),
            json!({"_id": "c2", "s": "B", "o": [{"k": 1}]}),
            json!({"_id": "drafts.a1", "_type": "a", "n": 3, "s": "a"}),
            json!({"_id": "drafts.b9", "_type": "b", "n": -1, "r": {"_ref": "b1"}}),
            json!({"_id": "versions.r.a2", "_type": "a", "n": 2, "s": "c"}),
        ]
        .into_iter()
        .map(Value::from)
        .collect(),
    )
}

/// The result of `query` against `source`, comparable by text.
pub(super) fn outcome(query: &str, source: &dyn DocumentSource) -> String {
    limited(query, source, Limits::DEFAULT.query.max_steps)
}

/// [`outcome`] with at most `max_steps` evaluation steps.
pub(super) fn limited(query: &str, source: &dyn DocumentSource, max_steps: u64) -> String {
    let mut run = Run::default().param("t", json!("a"));
    run.cx.limits.max_steps = max_steps;
    run.outcome(query, source)
}

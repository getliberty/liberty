//! The writer's in-memory view of the documents it wrote or read, bounded:
//! allocated once for `VIEW_MAX` entries plus a pipeline's worth, so it
//! never rehashes under load; past `VIEW_MAX` it keeps only the documents
//! of batches still in flight (those must stay: a fresh read could miss
//! their uncommitted writes). Clearing it is always safe once nothing is in
//! flight (the next batch reads what it lacks).

use std::collections::{HashMap, HashSet};

use crate::path::plan::DocState;

/// Entries kept before the view shrinks to the in-flight documents.
const VIEW_MAX: usize = 16_384;
/// Head room above `VIEW_MAX` for the batches of one pipeline.
const HEADROOM: usize = 4_096;

/// Document id → its state as of the last batch this writer planned.
#[derive(Debug)]
pub(crate) struct View(HashMap<String, DocState>);

impl View {
    pub(crate) fn new() -> Self {
        Self(HashMap::with_capacity(VIEW_MAX + HEADROOM))
    }

    pub(crate) fn get(&self, id: &str) -> Option<&DocState> {
        self.0.get(id)
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    pub(crate) fn insert(&mut self, id: String, state: DocState) {
        self.0.insert(id, state);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Past `VIEW_MAX` entries, keeps only `in_flight`'s documents.
    /// `O(len)`, at most once per `VIEW_MAX - |in_flight|` inserts.
    pub(crate) fn bound(&mut self, in_flight: &HashSet<&str>) {
        if self.0.len() > VIEW_MAX {
            self.0.retain(|id, _| in_flight.contains(id.as_str()));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use liberty_value::Value;
    use time::OffsetDateTime;

    use super::{VIEW_MAX, View};
    use crate::path::plan::DocState;

    fn state() -> DocState {
        DocState {
            rev: "r".to_owned(),
            updated_at: OffsetDateTime::UNIX_EPOCH,
            body: Value::Null,
        }
    }

    #[test]
    fn past_the_bound_only_in_flight_documents_stay() {
        let mut view = View::new();
        for n in 0..=VIEW_MAX {
            view.insert(format!("d{n}"), state());
        }
        view.bound(&HashSet::from(["d1", "d2"]));
        assert_eq!(view.0.len(), 2);
        assert!(view.contains("d1") && view.contains("d2"));
        view.insert("d3".to_owned(), state());
        view.bound(&HashSet::new());
        assert_eq!(view.0.len(), 3, "under the bound nothing is dropped");
    }
}

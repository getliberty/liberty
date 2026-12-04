//! The in-memory reference source: tests, the suite runner, store residuals.

use std::collections::HashMap;
use std::sync::Arc;

use super::{DocumentSource, Guarantee, Scan, ScanRequest, SourceError};
use crate::value::Value;

/// Documents held in memory, already presented (perspective applied).
///
/// Scans return every document in the order given to [`MemorySource::new`]
/// and guarantee nothing, so the evaluator applies the whole filter, order
/// and slice itself: evaluation over this source is the reference result.
#[derive(Debug, Default)]
pub struct MemorySource {
    documents: Vec<Value>,
    /// `_id` → index of the first document with that id.
    by_id: HashMap<Arc<str>, usize>,
}

impl MemorySource {
    /// A source over `documents`, scanned in this order.
    pub fn new(documents: Vec<Value>) -> Self {
        let mut by_id = HashMap::with_capacity(documents.len());
        for (index, document) in documents.iter().enumerate() {
            if let Some(Value::String(id)) = document.as_object().and_then(|d| d.get("_id")) {
                by_id.entry(Arc::clone(id)).or_insert(index);
            }
        }
        Self { documents, by_id }
    }

    /// The documents, in scan order.
    pub fn documents(&self) -> &[Value] {
        &self.documents
    }
}

impl DocumentSource for MemorySource {
    fn scan(&self, _request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        Ok(Scan {
            docs: Box::new(self.documents.iter().cloned().map(Ok)),
            guarantee: Guarantee::default(),
        })
    }

    fn get(&self, ids: &[&str]) -> Result<Vec<Option<Value>>, SourceError> {
        ids.iter().map(|id| self.get_one(id)).collect()
    }

    /// O(1): one hash lookup, no allocation (the document is shared).
    fn get_one(&self, id: &str) -> Result<Option<Value>, SourceError> {
        Ok(self
            .by_id
            .get(id)
            .and_then(|&index| self.documents.get(index))
            .cloned())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::MemorySource;
    use crate::source::{DocumentSource, Guarantee, ScanRequest};
    use crate::value::Value;

    fn source() -> MemorySource {
        MemorySource::new(vec![
            Value::from(json!({"_id": "b", "n": 1})),
            Value::from(json!({"_id": "a", "n": 2})),
            Value::from(json!({"_id": "a", "n": 3})),
            Value::from(json!({"no": "id"})),
        ])
    }

    #[test]
    fn scans_everything_in_the_given_order_without_guarantees() {
        let source = source();
        let scan = source
            .scan(&ScanRequest::everything())
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(scan.guarantee, Guarantee::default());
        let docs: Vec<Value> = scan
            .docs
            .map(|d| d.unwrap_or_else(|e| panic!("{e}")))
            .collect();
        assert_eq!(docs, source.documents());
    }

    #[test]
    fn gets_by_id_in_request_order_first_wins() {
        let found = source()
            .get(&["a", "x", "b"])
            .unwrap_or_else(|e| panic!("{e}"));
        let n: Vec<Option<serde_json::Value>> = found
            .iter()
            .map(|doc| doc.as_ref().map(|d| d.to_json()["n"].clone()))
            .collect();
        assert_eq!(n, [Some(json!(2)), None, Some(json!(1))]);
    }
}

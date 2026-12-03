//! `GET /v{v}/data/history/{dataset}/transactions` NDJSON lines.

use std::collections::BTreeMap;

use liberty_core::{DocumentId, TransactionId};
use serde::{Deserialize, Serialize};

use crate::data::listen::Effects;

/// One line of the transaction log stream. `E` is one document's effects and
/// `M` the mutations (stored JSON text passes through as `&RawValue`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransactionLogEntry<E = Effects, M = Vec<serde_json::Value>> {
    /// The transaction id.
    pub id: TransactionId,
    /// Transaction time, ISO 8601 UTC.
    pub timestamp: String,
    /// The user id that committed it.
    pub author: String,
    /// Every document it touched.
    #[serde(rename = "documentIDs")]
    pub document_ids: Vec<DocumentId>,
    /// Mendoza effects per document id, with `effectFormat=mendoza`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<BTreeMap<String, E>>,
    /// The mutations, unless `excludeMutations=true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mutations: Option<M>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn matches_the_documented_shape() {
        let line = json!({
            "id": "tx1", "timestamp": "2026-12-02T10:00:00.000000Z", "author": "p-abc",
            "documentIDs": ["drafts.x"],
            "effects": {"drafts.x": {"apply": [], "revert": []}},
        });
        let entry: TransactionLogEntry = serde_json::from_value(line.clone()).unwrap();
        assert_eq!(entry.document_ids[0].to_string(), "drafts.x");
        assert_eq!(serde_json::to_value(&entry).unwrap(), line);
    }
}

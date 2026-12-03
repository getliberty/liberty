//! `GET /v{v}/data/history/{dataset}/documents/{ids}` response: the documents as they stood at a revision or a
//! time. Missing ids are absent; Studio matches by `_id`.

use serde::{Deserialize, Serialize};

/// The documents answer. `D` is a whole document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryDocumentsResponse<D = serde_json::Value> {
    /// The documents found, in any order.
    pub documents: Vec<D>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn matches_the_documented_shape() {
        let wire = json!({"documents": [{"_id": "a", "_rev": "tx1"}]});
        let body: HistoryDocumentsResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(body.documents.len(), 1);
        assert_eq!(serde_json::to_value(&body).unwrap(), wire);
    }
}

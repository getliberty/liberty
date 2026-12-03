//! `GET /v{v}/data/doc/{dataset}/{ids}`.

use serde::{Deserialize, Serialize};

/// A successful document fetch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocResponse<D = serde_json::Value> {
    /// Server time in milliseconds.
    pub ms: u64,
    /// The documents found, in any order; `null` with `excludeContent=true`.
    pub documents: Option<Vec<D>>,
    /// The requested ids that were not returned, and why.
    pub omitted: Vec<Omitted>,
}

/// A requested document that is not in the response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Omitted {
    /// The requested id, as given: any UTF-8 text, since ids are "not
    /// validated beyond UTF-8" (D:doc), so it need not be a valid
    /// document id.
    pub id: String,
    /// Why it was left out.
    pub reason: OmitReason,
}

/// Why a requested document was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OmitReason {
    /// It does not exist.
    Existence,
    /// The caller may not read it.
    Permission,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn matches_the_documented_shape() {
        let wire = json!({
            "ms": 123,
            "documents": [{"_id": "abc123", "_type": "post"}],
            "omitted": [{"id": "abc321", "reason": "existence"}],
        });
        let response: DocResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(response.omitted[0].reason, OmitReason::Existence);
        assert_eq!(serde_json::to_value(&response).unwrap(), wire);
    }

    #[test]
    fn exclude_content_sends_null_documents() {
        let response: DocResponse = DocResponse {
            ms: 1,
            documents: None,
            omitted: vec![],
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({"ms": 1, "documents": null, "omitted": []})
        );
    }
}

//! Comments addon dataset setup response (`POST /v{v}/comments/{dataset}/setup`).

use serde::{Deserialize, Serialize};

/// The response body of `POST /v{v}/comments/{dataset}/setup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentsSetupResponse {
    /// The name of the created comments addon dataset (e.g. `<dataset>-comments`).
    pub dataset_name: String,
    /// Always `ok` (fixture `comments-setup`).
    pub response: SetupOutcome,
}

/// The `response` field of a setup answer: the hosted API only ever says `ok`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupOutcome {
    /// The addon dataset exists.
    Ok,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn comments_setup_response_round_trips() {
        let wire = json!({"datasetName": "production-comments", "response": "ok"});
        let decoded: CommentsSetupResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(decoded.dataset_name, "production-comments");
        assert_eq!(serde_json::to_value(&decoded).unwrap(), wire);
    }
}

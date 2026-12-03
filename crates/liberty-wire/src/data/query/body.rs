//! `GET|POST /v{v}/data/query/{dataset}`.

use serde::{Deserialize, Serialize};

use super::source_map::ContentSourceMap;

/// The body of a query `POST`. Any other key is a 400 on Sanity, hence
/// `deny_unknown_fields`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct QueryRequest {
    /// The GROQ query.
    pub query: String,
    /// Query parameters, keyed without the `$`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Map<String, serde_json::Value>>,
    /// `false` omits `query` from the response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_query: Option<bool>,
}

/// A successful query response. Fields serialize in this order (Sanity's):
/// `ms`, `query`, `result`, `resultSourceMap`, `syncTags`, `explain`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResponse<R = serde_json::Value> {
    /// Server time in milliseconds.
    pub ms: u64,
    /// The query, echoed unless the request said `returnQuery=false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// The result: any JSON value (`null` when nothing matched `[0]`).
    pub result: R,
    /// Content Source Map, present only when `resultSourceMap` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_source_map: Option<ContentSourceMap>,
    /// Opaque `s1:<tag>` tags for the Live Content API: absent at API
    /// version v1, present from v2021-03-25 (OQ-23, fixture `sync-tags`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_tags: Option<Vec<String>>,
    /// The query plan as text, with `explain=true|only` (authenticated
    /// callers only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn response_matches_the_documented_shape() {
        let wire = json!({"ms": 12, "query": "*[_type == 'book']", "result": [{"_id": "book-1"}], "syncTags": ["s1:abc123"]});
        let response: QueryResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            response.sync_tags.as_deref(),
            Some(&["s1:abc123".to_owned()][..])
        );
        assert_eq!(serde_json::to_value(&response).unwrap(), wire);
    }

    #[test]
    fn response_omits_query_when_not_returned() {
        let response = QueryResponse {
            ms: 1,
            query: None,
            result: json!(null),
            result_source_map: None,
            sync_tags: None,
            explain: None,
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"ms":1,"result":null}"#
        );
    }

    #[test]
    fn response_keeps_sanitys_key_order() {
        let response = QueryResponse {
            ms: 2,
            query: Some("*".to_owned()),
            result: json!([]),
            result_source_map: None,
            sync_tags: Some(vec![]),
            explain: Some("scan".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"ms":2,"query":"*","result":[],"syncTags":[],"explain":"scan"}"#
        );
    }

    #[test]
    fn request_rejects_unknown_body_keys() {
        let ok = json!({"query": "*", "params": {"a": 1}});
        assert!(serde_json::from_value::<QueryRequest>(ok).is_ok());
        let bad = json!({"query": "*", "perspective": "raw"});
        assert!(serde_json::from_value::<QueryRequest>(bad).is_err());
    }
}

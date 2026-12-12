//! What a `/data/query` request asks for, from its URL parameters and (on
//! POST) its body. The body carries the query, its
//! parameters and `returnQuery`; every option stays in the URL.

use liberty_groq::Params;
use liberty_wire::{CacheMode, Explain, QueryParams, QueryRequest, ResultSourceMapMode};

use crate::error::{ApiError, BadRequestKind};

/// One query request, GET or POST.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::routes) struct QueryInput {
    /// The GROQ text.
    pub(in crate::routes) query: String,
    /// `$name` values.
    pub(in crate::routes) params: Params,
    /// `perspective`, unparsed (resolved against the API version).
    pub(in crate::routes) perspective: Option<String>,
    /// Whether the response echoes the query.
    pub(in crate::routes) return_query: bool,
    /// `explain`.
    pub(in crate::routes) explain: Option<Explain>,
    /// `resultSourceMap`.
    pub(in crate::routes) result_source_map: Option<ResultSourceMapMode>,
    /// `cacheMode`.
    pub(in crate::routes) cache_mode: Option<CacheMode>,
}

impl QueryInput {
    /// A GET: everything from the URL; `query` is required.
    pub(in crate::routes) fn from_url(url: QueryParams) -> Result<Self, ApiError> {
        let query = url.query.ok_or_else(|| ApiError::BadRequest {
            kind: BadRequestKind::HttpBadRequest,
            description: "Missing query parameter \"query\"".to_owned(),
        })?;
        Ok(Self {
            query,
            params: url.params,
            perspective: url.perspective,
            return_query: url.return_query.unwrap_or(true),
            explain: url.explain,
            result_source_map: url.result_source_map,
            cache_mode: url.cache_mode,
        })
    }

    /// A POST: query, parameters and `returnQuery` from the body (exactly
    /// `{query, params?, returnQuery?}`, read by [`crate::extract::JsonBody`]),
    /// options from the URL.
    pub(in crate::routes) fn from_body(url: QueryParams, request: QueryRequest) -> Self {
        Self {
            query: request.query,
            // No `params` key is no parameters.
            params: match request.params {
                Some(params) => params,
                None => Params::new(),
            },
            perspective: url.perspective,
            return_query: request.return_query.or(url.return_query).unwrap_or(true),
            explain: url.explain,
            result_source_map: url.result_source_map,
            cache_mode: url.cache_mode,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn url(pairs: &[(&str, &str)]) -> QueryParams {
        let pairs: Vec<_> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        QueryParams::parse(&pairs).unwrap()
    }

    fn post(url: QueryParams, body: &str) -> QueryInput {
        QueryInput::from_body(url, serde_json::from_str(body).unwrap())
    }

    #[test]
    fn get_and_post_describe_the_same_request() {
        let get = QueryInput::from_url(url(&[
            ("query", "*[_id == $id]"),
            ("$id", "\"a\""),
            ("returnQuery", "false"),
        ]))
        .unwrap();
        let post = post(
            url(&[]),
            r#"{"query": "*[_id == $id]", "params": {"id": "a"}, "returnQuery": false}"#,
        );
        assert_eq!(get, post);
        assert_eq!(get.params["id"], json!("a"));
    }

    #[test]
    fn get_needs_a_query() {
        assert!(QueryInput::from_url(url(&[("perspective", "raw")])).is_err());
    }
}

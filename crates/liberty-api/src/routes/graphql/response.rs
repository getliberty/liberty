//! Bounded GraphQL response shaping and serialization directly over
//! `&liberty_groq::Value` (`graphql/result-json-roundtrip`):
//! - Concrete queries shape and serialize inside the GROQ evaluation's own
//!   `QuerySlot` (`encode_groq_response`), eliminating the JSON →
//!   `serde_json::Value` → reshaped `serde_json::Value` round-trip and the
//!   second `spawn_blocking` hop.
//! - Introspection-only queries (no GROQ) serialize directly off the async
//!   runtime under a `query_slots` permit, charging exact bytes before the
//!   permit goes (`admission::staging`).

use axum::response::Response;
use liberty_core::HttpLimits;
use liberty_graphql::CompiledQuery;
use liberty_groq::Value as GroqValue;
use liberty_value::JsFormatter;
use liberty_wire::manage::graphql::GraphqlResponse;

use super::cache::run_blocking;
use super::request::graphql_bad_request;
use crate::admission::RequestBudget;
use crate::admission::bounded_json::bounded_json;
use crate::error::ApiError;
use crate::routes::data::engine::{EncodeError, EncodeOutcome, whole_json_response};

/// Shapes `groq_result` with `compiled` and serializes `{"data": ...}` directly
/// to capped UTF-8 JSON bytes (`JsFormatter`, zero intermediate
/// `serde_json::Value` tree). Used both inside the GROQ evaluation slot and by
/// introspection-only queries.
pub(super) fn encode_groq_response(
    compiled: &CompiledQuery,
    groq_result: Option<&GroqValue>,
    limit: u64,
) -> Result<EncodeOutcome, EncodeError> {
    let shaped = compiled
        .shape_groq_response(groq_result)
        .map_err(|err| EncodeError::Internal(format!("GraphQL result shaping failed: {err}")))?;
    match bounded_json(&shaped, limit, JsFormatter) {
        Ok(bytes) => Ok(EncodeOutcome::Bytes(bytes)),
        Err(err) if err.is_io() => Ok(EncodeOutcome::TooLarge),
        Err(err) => Err(EncodeError::Internal(format!(
            "GraphQL response JSON: {err}"
        ))),
    }
}

/// The 400 error body when a shaped GraphQL response exceeds `output_limit`.
pub(super) fn response_too_large() -> Response {
    graphql_bad_request(GraphqlResponse::error(
        "GraphQL response exceeds the output size limit",
    ))
}

/// Shapes an introspection-only `compiled` operation (no GROQ query) and
/// serializes `{"data": ...}` off the async runtime under a `query_slots`
/// permit, bounded by `output_limit`, charging its exact bytes there
/// (`admission::staging`).
pub(super) async fn shape_introspection_and_respond(
    budget: &RequestBudget,
    http_limits: &HttpLimits,
    output_limit: u64,
    compiled: CompiledQuery,
) -> Result<Response, ApiError> {
    let limit = u64::from(budget.result_memory.share()).min(output_limit);
    let (memory, peer) = (budget.result_memory.clone(), budget.peer);
    let outcome = run_blocking(budget, move || {
        let json = match encode_groq_response(&compiled, None, limit) {
            Ok(EncodeOutcome::Bytes(bytes)) => String::from_utf8(bytes).map_err(|err| {
                ShapeOutcome::Internal(ApiError::internal(format!("GraphQL response UTF-8: {err}")))
            })?,
            Ok(EncodeOutcome::TooLarge) => return Err(ShapeOutcome::TooLarge),
            Err(EncodeError::Internal(msg)) => {
                return Err(ShapeOutcome::Internal(ApiError::internal(msg)));
            }
            Err(EncodeError::Groq(err)) => {
                return Err(ShapeOutcome::Internal(ApiError::internal(err.to_string())));
            }
        };
        memory
            .charge_written(peer, json)
            .map_err(ShapeOutcome::Internal)
    })
    .await?;
    let charged = match outcome {
        Ok(charged) => charged,
        Err(ShapeOutcome::TooLarge) => return Ok(response_too_large()),
        Err(ShapeOutcome::Internal(err)) => return Err(err),
    };
    let held = charged.admit_or_shed(budget).await?;
    Ok(whole_json_response(held, budget.started, http_limits))
}

enum ShapeOutcome {
    TooLarge,
    Internal(ApiError),
}

#[cfg(test)]
fn bounded_graphql_json(response: &GraphqlResponse, limit: u64) -> Result<String, ShapeOutcome> {
    // Numbers as `JSON.stringify` writes them (`0.000001`, `1e+21`), as
    // the query endpoint does.
    match bounded_json(response, limit, JsFormatter) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|err| {
            ShapeOutcome::Internal(ApiError::internal(format!("GraphQL response UTF-8: {err}")))
        }),
        Err(err) if err.is_io() => Err(ShapeOutcome::TooLarge),
        Err(err) => Err(ShapeOutcome::Internal(ApiError::internal(format!(
            "GraphQL response JSON: {err}"
        )))),
    }
}

#[cfg(test)]
mod tests {
    use liberty_wire::manage::graphql::GraphqlResponse;
    use serde_json::json;

    use super::{ShapeOutcome, bounded_graphql_json};

    #[test]
    fn response_cap_counts_escaped_json_bytes() {
        let response = GraphqlResponse::data(json!({"text":"é\"\n"}));
        let expected = serde_json::to_string(&response).unwrap();
        let size = expected.len() as u64;
        let Ok(at_limit) = bounded_graphql_json(&response, size) else {
            panic!("a result that fits exactly must serialize");
        };
        assert_eq!(at_limit, expected);
        assert!(matches!(
            bounded_graphql_json(&response, size - 1),
            Err(ShapeOutcome::TooLarge)
        ));
    }

    /// A shaped result writes numbers as `JSON.stringify` does, whether it
    /// read them as floats or as integers.
    #[test]
    fn writes_numbers_as_javascript_does() {
        let data: serde_json::Value =
            serde_json::from_str("[0.000001,1e17,9007199254740994,1e21]").unwrap();
        let response = GraphqlResponse::data(json!({ "n": data }));
        let Ok(text) = bounded_graphql_json(&response, u64::MAX) else {
            unreachable!("an unbounded response always serializes");
        };
        assert_eq!(
            text,
            r#"{"data":{"n":[0.000001,100000000000000000,9007199254740994,1e+21]}}"#
        );
    }
}

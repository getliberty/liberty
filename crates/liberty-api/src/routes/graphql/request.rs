//! Parsing GraphQL execution inputs from POST JSON bodies and GET query
//! strings, plus 400 GraphQL error formatting.

use axum::Json;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use liberty_graphql::Variables;
use liberty_wire::GraphqlParams;
use liberty_wire::manage::graphql::{GraphqlExecuteRequest, GraphqlResponse};
use serde_json::Value;

use crate::error::ApiError;

/// Parsed GraphQL operation input from either POST or GET.
pub(super) struct GraphqlInput {
    pub(super) query: String,
    pub(super) operation_name: Option<String>,
    pub(super) variables: Variables,
}

/// Raw GraphQL execution request payload, decoded after private-dataset auth
/// so anonymous callers on private/custom datasets always receive 401 first.
pub(super) enum RawInput {
    Post {
        body: axum::body::Bytes,
        query: Option<String>,
        operation_name: Option<String>,
        variables_raw: Option<String>,
    },
    Get {
        query: Option<String>,
        operation_name: Option<String>,
        variables_raw: Option<String>,
    },
}

impl RawInput {
    /// Validates POST URL query parameters (ignoring unknown names, rejecting
    /// repeats) and bundles the raw request bytes + URL overrides for decoding
    /// after dataset ACL checks.
    pub(super) fn from_post(
        pairs: &[(String, String)],
        body: axum::body::Bytes,
    ) -> Result<(Option<String>, Self), ApiError> {
        let params = GraphqlParams::parse_post(pairs)?;
        Ok((
            params.perspective,
            Self::Post {
                body,
                query: params.query,
                operation_name: params.operation_name,
                variables_raw: params.variables,
            },
        ))
    }

    /// Validates GET URL query parameters (`query`, `operationName`,
    /// `variables`, `perspective`, `tag`, ignoring unknown names) and defers
    /// GraphQL field errors until after dataset ACL checks.
    pub(super) fn from_get(pairs: &[(String, String)]) -> Result<(Option<String>, Self), ApiError> {
        let params = GraphqlParams::parse_get(pairs)?;
        Ok((
            params.perspective,
            Self::Get {
                query: params.query,
                operation_name: params.operation_name,
                variables_raw: params.variables,
            },
        ))
    }

    /// Decodes into a [`GraphqlInput`] or a 400 GraphQL `{"errors":[...]}` response.
    pub(super) fn decode(self) -> Result<GraphqlInput, Response> {
        match self {
            Self::Post {
                body,
                query,
                operation_name,
                variables_raw,
            } => decode_post_body(&body, query, operation_name, variables_raw.as_deref()),
            Self::Get {
                query,
                operation_name,
                variables_raw,
            } => decode_get_fields(query, operation_name, variables_raw.as_deref()),
        }
    }
}

/// Renders a GraphQL client error envelope with HTTP 400.
pub(super) fn graphql_bad_request(body: GraphqlResponse) -> Response {
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

/// Decodes a POST GraphQL request; URL query parameters take precedence over
/// JSON body fields (`conformance/fixtures/oracle/graphql-url-params.json`).
fn decode_post_body(
    bytes: &[u8],
    url_query: Option<String>,
    url_operation_name: Option<String>,
    url_variables_raw: Option<&str>,
) -> Result<GraphqlInput, Response> {
    let body = if bytes.is_empty() && url_query.is_some() {
        GraphqlExecuteRequest {
            query: None,
            operation_name: None,
            variables: None,
        }
    } else {
        serde_json::from_slice(bytes).map_err(|err| {
            graphql_bad_request(GraphqlResponse::error(format!(
                "Invalid GraphQL request body: {err}"
            )))
        })?
    };
    let Some(query) = url_query.or(body.query) else {
        return Err(graphql_bad_request(GraphqlResponse::error(
            "Missing required field \"query\"",
        )));
    };
    let variables = match url_variables_raw {
        Some(raw) => parse_variables_json(Some(raw))?,
        None => parse_variables(body.variables)?,
    };
    Ok(GraphqlInput {
        query,
        operation_name: url_operation_name.or(body.operation_name),
        variables,
    })
}

fn decode_get_fields(
    query: Option<String>,
    operation_name: Option<String>,
    variables_raw: Option<&str>,
) -> Result<GraphqlInput, Response> {
    let Some(query) = query else {
        return Err(graphql_bad_request(GraphqlResponse::error(
            "Missing required query parameter \"query\"",
        )));
    };
    let variables = parse_variables_json(variables_raw)?;
    Ok(GraphqlInput {
        query,
        operation_name,
        variables,
    })
}

fn parse_variables(value: Option<Value>) -> Result<Variables, Response> {
    match value {
        None | Some(Value::Null) => Ok(Variables::new()),
        Some(Value::Object(map)) => Ok(map),
        Some(_) => Err(graphql_bad_request(GraphqlResponse::error(
            "GraphQL variables must be a JSON object",
        ))),
    }
}

fn parse_variables_json(raw: Option<&str>) -> Result<Variables, Response> {
    let Some(raw) = raw else {
        return Ok(Variables::new());
    };
    let val = serde_json::from_str::<Value>(raw).map_err(|err| {
        graphql_bad_request(GraphqlResponse::error(format!(
            "Invalid GraphQL variables JSON: {err}"
        )))
    })?;
    parse_variables(Some(val))
}

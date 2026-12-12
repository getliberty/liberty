//! `POST /v{v}/data/actions/{dataset}`. Human
//! review: admission and grants.
//!
//! Flow: the API version (404 before `Policy::ActionsEndpoint`, as the
//! route did not exist) → [`Admitted`] (the shared write gate and a commit
//! permit: `routes::data::commit`) → the body (within
//! `RequestLimits::mutate_body_bytes`), decoded into actions → the dataset
//! (404, under a store slot) → `Store::commit` → `{transactionId}`.
//!
//! Grants: per-dataset and per-document compiled role grants (including addon
//! dataset rules) are resolved via [`ResolvedCommitAccess`] and enforced
//! atomically on every planned document write inside `Store::commit`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, post};
use liberty_core::Policy;

use super::request::execute;
use crate::admission::RequestBudget;
use crate::error::ApiError;
use crate::extract::{self, BodyBytes, HostCaller, RawQuery, from_parts_extractor};
use crate::framework::{AuthNeed, BodyLimit, EndpointSpec, Scope};
use crate::routes::data::commit::Admitted;
use crate::state::AppState;
use crate::telemetry;

/// The actions endpoint.
pub(in crate::routes::data) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/actions/{dataset}",
    Scope::Dataset,
    AuthNeed::AuthenticatedAfterLookup,
    route,
)
.fallback_501()
.with_body(BodyLimit::Mutation);

/// Only `POST`: every other method answers the shared 501.
fn route() -> MethodRouter<Arc<AppState>> {
    post(actions)
}

/// The endpoint exists at the request's API version: before
/// `Policy::ActionsEndpoint` it is the hosted bare 404 `httpNotFound`
/// (oracle `document-actions`, v1 probes), whoever asks.
struct Served;

from_parts_extractor!(Served, |parts| {
    let extract::ApiVersion(version) = extract::ApiVersion::from_parts(parts)?;
    if Policy::ActionsEndpoint.applies(version) {
        Ok(Self)
    } else {
        Err(ApiError::EndpointNotServed)
    }
});

/// The URL parameters of an actions request: only `tag` (logged, the one
/// `@sanity/client` sends); any other name is refused, as the hosted API
/// refuses it (OQ-9, oracle `document-actions`).
struct NoParams;

/// The parameters an actions request may carry.
const KNOWN_PARAMS: &[&str] = &["tag"];

from_parts_extractor!(NoParams, |parts| {
    let RawQuery(pairs) = RawQuery::from_parts(parts);
    let names: Vec<String> = pairs
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| !KNOWN_PARAMS.contains(&name.as_str()))
        .collect();
    if names.is_empty() {
        Ok(Self)
    } else {
        Err(ApiError::UnknownQueryParameters { names })
    }
});

async fn actions(
    Served: Served,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    admitted: Admitted<HostCaller, NoParams>,
    BodyBytes(body): BodyBytes,
) -> Result<Response, ApiError> {
    let Admitted {
        scope,
        identity,
        author,
        version,
        permit,
        ..
    } = admitted;
    let (response, _outcome) = execute(
        &state.grants,
        &budget,
        &scope,
        &identity,
        author,
        body,
        version,
        state.query_limits.memory,
        state.limits.request_timeout,
        Some(state.telemetry.recorder()),
        None,
    )
    .await?;
    // The limits count commits, not response writing.
    drop(permit);
    Ok(telemetry::proven_by_commit(Json(response).into_response()))
}

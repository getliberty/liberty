//! GraphQL API management handlers:
//! `GET /apis/graphql`, `HEAD|PUT|DELETE /apis/graphql/{dataset}/{tag}`, and
//! `POST /apis/graphql/{dataset}/{tag}/validate`.
//!
//! - this file: the routes, the list and `HEAD` (data-plane reads).
//! - `changes`: validate, deploy and undeploy, each a management command
//!   (`graphql.validate`, `graphql.deploy`, `graphql.undeploy`) run through
//!   the pipeline as the data-plane caller the route always accepted.
//! - `answers`: their established wire answers to a refused command.
//!
//! The list stays a data-plane read (`AuthNeed::Authenticated`): any
//! caller authenticated for the project lists its APIs, a member with a
//! custom role included, which `graphql.list`'s grant (`sanity.project`
//! read, built-in roles only) would refuse.

mod answers;
mod changes;

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, head};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use liberty_core::{DatasetScope, Timestamp};
use liberty_store::GraphqlApiRow;
use liberty_wire::manage::graphql::{
    GraphqlApiEntry, GraphqlGeneration, HEADER_GRAPHQL_GENERATION, HEADER_GRAPHQL_PLAYGROUND,
};

pub(super) use changes::{API_COMMANDS, VALIDATE_COMMANDS, validate_route};

use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, DatasetName, GraphqlTag, ProjectHost};
use crate::state::AppState;

pub(super) fn list_route() -> MethodRouter<Arc<AppState>> {
    get(list)
}

pub(super) fn item_route() -> MethodRouter<Arc<AppState>> {
    head(head_api)
        .put(changes::deploy)
        .delete(changes::undeploy)
}

/// `GET /v{version}/apis/graphql` — deployed GraphQL APIs of the host project.
async fn list(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    ProjectHost(project): ProjectHost,
) -> Result<Json<Vec<GraphqlApiEntry>>, ApiError> {
    let rows = state.store.catalog().graphql_apis(&project).await?;
    rows.into_iter()
        .map(|row| entry_of(&project, row))
        .collect::<Result<_, _>>()
        .map(Json)
}

/// `HEAD /v{version}/apis/graphql/{dataset}/{tag}` — generation & playground headers.
async fn head_api(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    ProjectHost(project): ProjectHost,
    DatasetName(dataset): DatasetName,
    GraphqlTag(tag): GraphqlTag,
) -> Result<Response, ApiError> {
    let scope = DatasetScope { project, dataset };
    let deployed = state.store.catalog().graphql_api(&scope, &tag).await?;
    let headers = generation_headers(&deployed.api.generation, deployed.api.playground_enabled)?;
    Ok((StatusCode::OK, headers).into_response())
}

fn entry_of(
    project: &liberty_core::ProjectId,
    row: GraphqlApiRow,
) -> Result<GraphqlApiEntry, ApiError> {
    let generation: GraphqlGeneration = row
        .generation
        .parse()
        .map_err(|error| ApiError::internal(format!("stored GraphQL generation: {error}")))?;
    Ok(GraphqlApiEntry {
        project_id: project.clone(),
        dataset: row.dataset,
        tag: row.tag,
        generation,
        playground_enabled: row.playground_enabled,
        created_at: Some(Timestamp::try_from(row.created_at)?),
        updated_at: Some(Timestamp::try_from(row.updated_at)?),
    })
}

/// Builds the `x-sanity-graphql-generation` and `x-sanity-graphql-playground`
/// response headers for `HEAD` requests.
pub(super) fn generation_headers(
    generation: &str,
    playground_enabled: bool,
) -> Result<HeaderMap, ApiError> {
    let mut headers = HeaderMap::new();
    let gen_val = HeaderValue::from_str(generation)
        .map_err(|err| ApiError::internal(format!("invalid generation header: {err}")))?;
    headers.insert(HeaderName::from_static(HEADER_GRAPHQL_GENERATION), gen_val);
    let pg_val = if playground_enabled {
        HeaderValue::from_static("true")
    } else {
        HeaderValue::from_static("false")
    };
    headers.insert(HeaderName::from_static(HEADER_GRAPHQL_PLAYGROUND), pg_val);
    Ok(headers)
}

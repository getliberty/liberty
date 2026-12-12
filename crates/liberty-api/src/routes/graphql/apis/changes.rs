//! `POST /apis/graphql/{dataset}/{tag}/validate`, `PUT` and `DELETE
//! /apis/graphql/{dataset}/{tag}`: `graphql.validate`, `graphql.deploy` and
//! `graphql.undeploy` through the management pipeline, as the data-plane
//! caller the routes always accepted (`AuthNeed::project_management`), and
//! answered as they always were (`GraphqlAnswers`).
//!
//! The specification is built here, on a query slot (`run_blocking`), so
//! the command only reads it. The compiled-schema cache changes only after
//! the call answers, that is after its transaction committed
//! (`GraphqlSchemaCache::deployed`, `undeployed`): a refused or rolled-back
//! deploy leaves no schema in it, and an undeploy evicts only once the API
//! is gone.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, post};
use http::StatusCode;
use liberty_core::DatasetScope;
use liberty_manage::graphql::{
    Deploy, SchemaChange, Specification, Undeploy, Validate, Validation,
};
use liberty_wire::manage::graphql::{
    GraphqlDeployRequest, GraphqlDeployResponse, GraphqlSchemaChange, GraphqlValidateResponse,
};
use serde_json::value::RawValue;

use super::answers::{GraphqlAnswers, Route};
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::{ApiError, BadRequestKind, RequiredExtension};
use crate::extract::{ApiVersion, GraphqlTag, HostDataset, JsonBody, from_parts_extractor};
use crate::framework::{ManagementCall, MethodCommands};
use crate::routes::graphql::cache::run_blocking;
use crate::state::AppState;

/// The commands of `PUT` and `DELETE` on an API (`HEAD` reads without one).
pub(in crate::routes::graphql) const API_COMMANDS: MethodCommands =
    MethodCommands::NONE.put::<Deploy>().delete::<Undeploy>();

/// The command of `POST …/validate`.
pub(in crate::routes::graphql) const VALIDATE_COMMANDS: MethodCommands =
    MethodCommands::NONE.post::<Validate>();

pub(in crate::routes::graphql) fn validate_route() -> MethodRouter<Arc<AppState>> {
    post(validate)
}

/// Shared head extractor for GraphQL API management routes (`validate`,
/// `deploy`, `undeploy`): validates `{version}`, resolves `(project, dataset)`,
/// extracts `{tag}` and reads the route's [`ManagementCall`].
pub(super) struct ApiTarget {
    scope: DatasetScope,
    tag: liberty_core::GraphqlTag,
    call: ManagementCall,
}

from_parts_extractor!(ApiTarget, |parts| {
    let ApiVersion(_) = ApiVersion::from_parts(parts)?;
    let HostDataset(scope) = HostDataset::from_parts(parts)?;
    let GraphqlTag(tag) = GraphqlTag::from_parts(parts)?;
    let call = parts
        .extensions
        .get::<ManagementCall>()
        .cloned()
        .ok_or_else(|| ApiError::missing_layer("ApiTarget", RequiredExtension::Route))?;
    Ok(Self { scope, tag, call })
});

/// `POST …/validate`: `graphql.validate`. An invalid specification is 400
/// with `valid: false`; a valid one lists its breaking and dangerous
/// changes against the deployed API.
async fn validate(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    ApiTarget { scope, tag, call }: ApiTarget,
    JsonBody(body): JsonBody<GraphqlDeployRequest>,
) -> Result<Response, ApiError> {
    let schema = compile(&state, &budget, body.schema).await?;
    let answers = GraphqlAnswers::new(&scope, Route::Validate);
    let command = Validate {
        project: scope.project,
        dataset: scope.dataset,
        tag,
        schema,
    };
    let validation = {
        let _store = StoreSlot::take(&budget).await?;
        call.run_answering(command, &answers).await?
    };
    let (status, response) = match validation {
        Validation::Invalid { error } => (
            StatusCode::BAD_REQUEST,
            GraphqlValidateResponse {
                valid: false,
                validation_error: Some(error),
                breaking_changes: Vec::new(),
                dangerous_changes: Vec::new(),
            },
        ),
        Validation::Valid {
            breaking,
            dangerous,
        } => (
            StatusCode::OK,
            GraphqlValidateResponse {
                valid: true,
                validation_error: None,
                breaking_changes: wire_changes(breaking),
                dangerous_changes: wire_changes(dangerous),
            },
        ),
    };
    Ok((status, Json(response)).into_response())
}

/// `PUT`: `graphql.deploy`. An invalid specification is refused (400)
/// before the call; a deployed one is cached once the call committed.
pub(super) async fn deploy(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    ApiTarget { scope, tag, call }: ApiTarget,
    JsonBody(body): JsonBody<GraphqlDeployRequest>,
) -> Result<Json<GraphqlDeployResponse>, ApiError> {
    let schema = compile(&state, &budget, body.schema).await?;
    let compiled = Arc::clone(schema.schema().map_err(|err| ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: err.to_string(),
    })?);
    let spec_text: Arc<str> = Arc::from(schema.raw().get());
    let answers = GraphqlAnswers::new(&scope, Route::Deploy);
    let command = Deploy {
        project: scope.project.clone(),
        dataset: scope.dataset.clone(),
        tag: tag.clone(),
        enable_playground: body.enable_playground,
        schema,
    };
    let deployed = {
        let _store = StoreSlot::take(&budget).await?;
        call.run_answering(command, &answers).await
    };
    let deployed = state
        .graphql_cache
        .deployed(&scope, &tag, spec_text, compiled, deployed)?;
    Ok(Json(GraphqlDeployResponse {
        location: format!("/v1/graphql/{}/{}", deployed.dataset, deployed.tag),
    }))
}

/// `DELETE`: `graphql.undeploy` (204); the cached schema is evicted once
/// the call committed.
pub(super) async fn undeploy(
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    ApiTarget { scope, tag, call }: ApiTarget,
) -> Result<StatusCode, ApiError> {
    let answers = GraphqlAnswers::new(&scope, Route::Undeploy);
    let command = Undeploy {
        project: scope.project.clone(),
        dataset: scope.dataset.clone(),
        tag: tag.clone(),
    };
    let undeployed = call.run_answering(command, &answers).await;
    state.graphql_cache.undeployed(&scope, &tag, undeployed)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `raw` built on a query slot under the server's GraphQL limits.
async fn compile(
    state: &AppState,
    budget: &RequestBudget,
    raw: Box<RawValue>,
) -> Result<Specification, ApiError> {
    let limits = state.graphql_limits;
    run_blocking(budget, move || Specification::compile(raw, &limits)).await
}

fn wire_changes(changes: Vec<SchemaChange>) -> Vec<GraphqlSchemaChange> {
    changes
        .into_iter()
        .map(|change| GraphqlSchemaChange {
            kind: change.kind,
            description: change.description,
        })
        .collect()
}

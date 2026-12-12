//! `GET /v{v}/data/references/{dataset}/documents/{id}/to`: cross-dataset (and
//! optionally internal) incoming references pointing to `(dataset, id)`.
//!
//! Security: authorizes the caller on the target dataset first (anonymous and
//! strangers on a private dataset receive an empty answer without scanning any
//! sibling dataset), then resolves [`liberty_auth::read_access`] separately
//! for every sibling live dataset in the project using that sibling's own
//! [`DatasetScope`] and `AclMode` so private or ungranted sibling datasets can
//! never leak into `references` or `totalCount`. Human review: access.

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use liberty_auth::read_access;
use liberty_core::{DatasetScope, DocumentId, RequestLimits};
use liberty_store::{
    DatasetHandle, FetchRequest, Fetched, IncomingReferencesRequest, ReadAccess, RequestedId,
    StoreError,
};
use liberty_wire::{IncomingReference, IncomingReferencesParams, IncomingReferencesResponse};

use crate::admission::RequestBudget;
use crate::admission::store_slot::CatalogReply;
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{
    DatasetName, ProjectHost, RawQuery, RequestIdentity, from_parts_extractor, param,
};
use crate::framework::{AuthNeed, EndpointSpec, Scope, grant_error, resolve_dataset_grants};
use crate::routes::data::engine::whole_json_response;
use crate::state::AppState;

/// The incoming references endpoint.
pub(crate) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/references/{dataset}/documents/{id}/to",
    Scope::Dataset,
    AuthNeed::ReadAccess,
    route,
)
.compressed();

fn route() -> MethodRouter<Arc<AppState>> {
    get(incoming_references)
}

struct TargetId(String);
from_parts_extractor!(TargetId, |parts| param(parts, "id").map(Self));

async fn incoming_references(
    State(state): State<Arc<AppState>>,
    RequestIdentity(identity): RequestIdentity,
    budget: RequestBudget,
    ProjectHost(project): ProjectHost,
    DatasetName(dataset): DatasetName,
    RawQuery(pairs): RawQuery,
    TargetId(raw_id): TargetId,
) -> Result<Response, ApiError> {
    let params = IncomingReferencesParams::parse(&pairs)?;
    let target_id: DocumentId = raw_id.parse().map_err(|error| ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: format!("invalid document id {raw_id:?}: {error}"),
    })?;
    let read = CatalogReply::stored(&budget).await?;
    let answer = fetch_incoming(&state, &identity, &project, dataset, target_id, &params).await?;
    let held = read.json(answer, too_large)?;
    Ok(whole_json_response(held, budget.started, &state.limits))
}

fn too_large() -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: "Incoming references exceed the response size limit".to_owned(),
    }
}

async fn fetch_incoming(
    state: &AppState,
    identity: &liberty_auth::Identity,
    project: &liberty_core::ProjectId,
    dataset: liberty_core::DatasetName,
    target_id: DocumentId,
    params: &IncomingReferencesParams,
) -> Result<IncomingReferencesResponse, ApiError> {
    let handles = state.store.catalog().dataset_handles(project).await?;
    let target_scope = DatasetScope {
        project: project.clone(),
        dataset: dataset.clone(),
    };
    let target_ds = handles
        .iter()
        .find(|h| h.scope.dataset == dataset)
        .ok_or_else(|| StoreError::DatasetNotFound(target_scope.clone()))?;
    let compiled = resolve_dataset_grants(&state.grants, project, identity, None).await?;
    let target_access = read_access(
        identity,
        &target_ds.scope,
        target_ds.acl_mode,
        compiled.as_ref(),
    )
    .map_err(|err| grant_error(&err))?;
    if !target_visible(state, target_ds, &target_access, &target_id).await? {
        return Ok(empty_response());
    }
    let sources = authorized_sources(
        handles,
        &dataset,
        params.exclude_internal_references,
        identity,
        compiled.as_ref(),
    )?;
    if sources.is_empty() {
        return Ok(empty_response());
    }
    let request = IncomingReferencesRequest {
        target_dataset: dataset,
        target_id,
        exclude_paths: params.exclude_paths,
        limit: params
            .limit
            .unwrap_or(RequestLimits::MAX_INCOMING_REFERENCES),
    };
    let result = state
        .store
        .incoming_references(project, &sources, &request)
        .await?;
    Ok(wire_response(result))
}

fn wire_response(result: liberty_store::IncomingReferencesResult) -> IncomingReferencesResponse {
    IncomingReferencesResponse {
        total_count: result.total_count,
        references: result
            .references
            .into_iter()
            .map(|item| IncomingReference {
                project_id: item.project_id,
                dataset_name: item.dataset_name,
                document_id: item.document_id,
                paths: item.paths,
            })
            .collect(),
    }
}

async fn target_visible(
    state: &AppState,
    target_ds: &DatasetHandle,
    access: &ReadAccess,
    target_id: &DocumentId,
) -> Result<bool, ApiError> {
    let id_text = target_id.to_string();
    if access.allows_nothing() || !access.may_allow_id(&id_text) {
        return Ok(false);
    }
    if !access.needs_body() {
        return Ok(true);
    }
    let req = FetchRequest {
        ids: vec![RequestedId::Document(target_id.clone())],
        include_all_versions: false,
    };
    let fetched = state
        .store
        .fetch_in(&target_ds.scope, &req, |_| access.clone())
        .await?;
    Ok(matches!(fetched.first(), Some(Fetched::Found { .. })))
}

fn authorized_sources(
    handles: Vec<DatasetHandle>,
    target_dataset: &liberty_core::DatasetName,
    exclude_internal: bool,
    identity: &liberty_auth::Identity,
    compiled: Option<&liberty_auth::CompiledGrants>,
) -> Result<Vec<(DatasetHandle, ReadAccess)>, ApiError> {
    let mut sources = Vec::with_capacity(handles.len());
    for handle in handles {
        if exclude_internal && handle.scope.dataset == *target_dataset {
            continue;
        }
        let access = read_access(identity, &handle.scope, handle.acl_mode, compiled)
            .map_err(|err| grant_error(&err))?;
        if !access.allows_nothing() {
            sources.push((handle, access));
        }
    }
    Ok(sources)
}

fn empty_response() -> IncomingReferencesResponse {
    IncomingReferencesResponse {
        total_count: 0,
        references: Vec::new(),
    }
}

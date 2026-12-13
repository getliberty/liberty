//! Dataset embeddings settings (`client.datasets.getEmbeddingsSettings` /
//! `editEmbeddingsSettings`): `GET|PUT /v{v}/datasets/{dataset}/settings/embeddings`
//! on a project host and `/v{v}/projects/{project}/datasets/{dataset}/settings/embeddings`
//! on any host (oracle fixtures `dataset-create-delete` and `embeddings-settings`).
//!
//! Settings are persisted in `public.dataset_embeddings`:
//! - Default (no row): `200 {"enabled": false, "status": "disabled"}`.
//! - `PUT {"enabled": false, ...}`: `200 {}`, disables embeddings and drops any
//!   `projection`.
//! - `PUT {"enabled": true, "projection"?: ...}`: `202 {}`, stores `enabled: true`,
//!   the optional `projection` and `status: "updating"`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get};
use http::StatusCode;
use liberty_core::DatasetScope;
use liberty_store::{EmbeddingsInput, StoredEmbeddingsSettings, StoredEmbeddingsStatus};
use liberty_wire::control::embeddings::{
    EmbeddingsSettings, EmbeddingsSettingsBody, EmbeddingsStatus, EmbeddingsUpdateResponse,
};

use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{ApiVersion, DatasetName, JsonBody, ProjectCaller, ProjectCallerSource};
use crate::state::AppState;

/// Validates an embeddings request body (the projection's byte bound,
/// [`EmbeddingsInput::new`]) and converts it to the store's typed
/// [`EmbeddingsInput`].
pub(super) fn parse_input(body: &EmbeddingsSettingsBody) -> Result<EmbeddingsInput<'_>, ApiError> {
    EmbeddingsInput::new(body.enabled, body.projection.as_deref()).map_err(|too_long| {
        ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: too_long.to_string(),
        }
    })
}

/// `GET|PUT` the embeddings settings, the caller found as `C` says: by the
/// host ([`HostCaller`](crate::extract::HostCaller)) or by the
/// `{project}` segment ([`ProjectCaller`]).
pub(super) fn route<C: ProjectCallerSource>() -> MethodRouter<Arc<AppState>> {
    get(read::<C>).put(edit::<C>)
}

async fn read<C: Into<ProjectCaller>>(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    caller: C,
    DatasetName(dataset): DatasetName,
) -> Result<Json<EmbeddingsSettings>, ApiError> {
    let ProjectCaller { project, .. } = caller.into();
    let _store = StoreSlot::take(&budget).await?;
    let stored = state
        .store
        .catalog()
        .embeddings_settings(&DatasetScope { project, dataset })
        .await?;
    Ok(Json(wire_settings(stored)))
}

async fn edit<C: Into<ProjectCaller>>(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    caller: C,
    DatasetName(dataset): DatasetName,
    JsonBody(body): JsonBody<EmbeddingsSettingsBody>,
) -> Result<(StatusCode, Json<EmbeddingsUpdateResponse>), ApiError> {
    // The endpoint table already refused an anonymous caller (401) and a
    // role that may not manage datasets (403); an unknown dataset is 404,
    // whatever the body asks for.
    let ProjectCaller { project, .. } = caller.into();
    let input = parse_input(&body)?;
    let _store = StoreSlot::take(&budget).await?;
    state
        .store
        .catalog()
        .set_embeddings_settings(&DatasetScope { project, dataset }, input)
        .await?;
    let status = match input {
        EmbeddingsInput::Enabled { .. } => StatusCode::ACCEPTED,
        EmbeddingsInput::Disabled => StatusCode::OK,
    };
    Ok((status, Json(EmbeddingsUpdateResponse {})))
}

fn wire_settings(stored: StoredEmbeddingsSettings) -> EmbeddingsSettings {
    EmbeddingsSettings {
        enabled: stored.enabled,
        projection: stored.projection,
        status: match stored.status {
            StoredEmbeddingsStatus::Disabled => EmbeddingsStatus::Disabled,
            StoredEmbeddingsStatus::Ready => EmbeddingsStatus::Ready,
            StoredEmbeddingsStatus::Updating => EmbeddingsStatus::Updating,
        },
    }
}

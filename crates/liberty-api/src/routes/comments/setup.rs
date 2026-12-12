//! `POST /v{v}/comments/{dataset}/setup`:
//! creates the private `<dataset>-comments` addon dataset for `{dataset}`.
//!
//! **Security (human review: dataset creation authz):** [`WriteCaller`] runs
//! `ProjectHost` → `RequestIdentity` → [`require_parent_write_access`] before
//! `ApiVersion` and `DatasetName` extraction and before any database lookup,
//! so unauthenticated or read-only callers cannot probe dataset existence.
//! Addon datasets are always created private.

use std::sync::Arc;

use axum::Json;
use axum::extract::{FromRequestParts, State};
use axum::routing::{MethodRouter, post};
use http::request::Parts;
use liberty_core::{DatasetScope, ProjectId};
use liberty_store::AddonProfile;
use liberty_wire::control::comments::{CommentsSetupResponse, SetupOutcome};

use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, DatasetName, ProjectHost, RequestIdentity};
use crate::framework::require_parent_write_access;
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    post(setup)
}

/// Authenticated project-host caller authorized to write before path-segment
/// validation or dataset resolution runs.
struct WriteCaller {
    project: ProjectId,
    user_id: String,
}

impl FromRequestParts<Arc<AppState>> for WriteCaller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let ProjectHost(project) = ProjectHost::from_request_parts(parts, state).await?;
        let identity = RequestIdentity::from_request_parts(parts, state).await?;
        let user_id = identity.user()?.id().to_owned();
        // Read `{dataset}` opportunistically so dataset-scoped write grants
        // evaluate against the real dataset while a syntactically invalid
        // dataset name still denies read-only callers 403 before 400.
        let scope = match DatasetName::from_parts(parts) {
            Ok(DatasetName(dataset)) => Some(DatasetScope {
                project: project.clone(),
                dataset,
            }),
            Err(ApiError::InvalidDatasetName(_) | ApiError::BadRequest { .. }) => None,
            Err(other) => return Err(other),
        };
        require_parent_write_access(&state.grants, &project, scope.as_ref(), &identity.0).await?;
        Ok(Self { project, user_id })
    }
}

async fn setup(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    caller: WriteCaller,
    _: ApiVersion,
    DatasetName(dataset): DatasetName,
) -> Result<Json<CommentsSetupResponse>, ApiError> {
    let scope = DatasetScope {
        project: caller.project,
        dataset,
    };
    let _store = StoreSlot::take(&budget).await?;
    let parent = state.store.dataset(&scope).await?;
    let created = state
        .store
        .catalog()
        .addons()
        .ensure(&parent, AddonProfile::Comments, &caller.user_id)
        .await?;
    Ok(Json(CommentsSetupResponse {
        dataset_name: created.to_string(),
        response: SetupOutcome::Ok,
    }))
}

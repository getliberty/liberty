//! `GET /v{v}/projects/{project}/datasets/{dataset}/acl`: the caller's compiled role grants in the
//! dataset (including addon-dataset rules such as viewer comments), which
//! Studio evaluates to enable editing. Anonymous, or a stranger holding no
//! role in the project (served as anonymous), → `[]`; a member gets 404
//! for an unknown dataset.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get};
use liberty_core::DatasetScope;
use liberty_wire::control::acl::GrantRow;

use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, DatasetName, ProjectCaller};
use crate::framework::resolve_dataset_grants;
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(acl)
}

async fn acl(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    caller: ProjectCaller,
    DatasetName(dataset): DatasetName,
) -> Result<Json<Vec<GrantRow>>, ApiError> {
    let identity = caller.identity.0;
    if !identity.holds_role() {
        return Ok(Json(Vec::new()));
    }
    let scope = DatasetScope {
        project: caller.project,
        dataset,
    };
    let ds = state.store.dataset(&scope).await?;
    let addon = identity.grant_profile(&state.store, &ds).await?;
    let compiled = resolve_dataset_grants(&state.grants, &scope.project, &identity, addon).await?;
    let rows = compiled
        .map_or_default(|grants| grants.acl_rows())
        .into_iter()
        .map(|grant| GrantRow {
            filter: grant.filter,
            permissions: grant
                .permissions
                .iter()
                .map(|permission| permission.as_str().to_owned())
                .collect(),
        })
        .collect();
    Ok(Json(rows))
}

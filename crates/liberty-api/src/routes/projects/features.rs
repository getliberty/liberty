//! `GET /v{v}/features`: the host project's
//! built-in capabilities and configured flags (`projects.features`).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get};

use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, ProjectHost};
use crate::state::AppState;

pub(super) fn route() -> MethodRouter<Arc<AppState>> {
    get(features)
}

async fn features(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    ProjectHost(project): ProjectHost,
) -> Result<Json<Vec<String>>, ApiError> {
    let row = state.store.catalog().project(&project).await?;
    Ok(Json(available(row.features)))
}

/// Private datasets are supported for every project. Without this flag the
/// CLI changes explicit private creation requests to public before sending
/// them (management-api §2.4). The dataset route still checks permissions.
/// Preserve configured order, including the first existing copy of the flag.
pub(super) fn available(mut configured: Vec<String>) -> Vec<String> {
    const PRIVATE_DATASET: &str = "privateDataset";
    let mut seen = false;
    configured.retain(|flag| {
        if flag != PRIVATE_DATASET {
            return true;
        }
        let first = !seen;
        seen = true;
        first
    });
    if !seen {
        configured.push(PRIVATE_DATASET.to_owned());
    }
    configured
}

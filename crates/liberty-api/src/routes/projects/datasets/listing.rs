//! Dataset listings: `GET
//! /v{v}/projects/{project}/datasets`, `GET /v{v}/datasets` and `GET
//! /v{v}/aliases` (`alias.list`, bearer admission). Addon datasets are
//! excluded from default listings and returned when filtered by
//! `datasetProfile` / `addonFor`.

use std::sync::Arc;

use axum::extract::State;
use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use liberty_core::{DatasetName as CoreDatasetName, ProjectId, Timestamp};
use liberty_manage::Command;
use liberty_manage::datasets::AliasList;
use liberty_store::{AddonProfile, DatasetListing};
use liberty_wire::control::dataset::{
    COMMENTS_PROFILE, CONTENT_PROFILE, DatasetInfo, DatasetListQuery, DatasetProfile,
};

use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{ApiVersion, ProjectCaller, ProjectHost, QueryParams};
use crate::framework::ManagementCall;
use crate::state::AppState;

pub(in crate::routes::projects) fn of_project_route() -> MethodRouter<Arc<AppState>> {
    get(of_project)
}

pub(in crate::routes::projects) fn aliases_route() -> MethodRouter<Arc<AppState>> {
    get(aliases)
}

pub(in crate::routes::projects) fn of_host_route() -> MethodRouter<Arc<AppState>> {
    get(of_host)
}

async fn of_project(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    caller: ProjectCaller,
    QueryParams(query): QueryParams<DatasetListQuery>,
) -> Result<Json<Vec<DatasetInfo>>, ApiError> {
    list(&state, &caller.project, &query).await
}

async fn aliases(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectHost(project): ProjectHost,
) -> Result<Json<<AliasList as Command>::Output>, ApiError> {
    call.run(AliasList { project }).await.map(Json)
}

async fn of_host(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _store: StoreSlot,
    ProjectHost(project): ProjectHost,
    QueryParams(query): QueryParams<DatasetListQuery>,
) -> Result<Json<Vec<DatasetInfo>>, ApiError> {
    list(&state, &project, &query).await
}

/// The project's datasets matching `query`; unknown project → 404.
async fn list(
    state: &AppState,
    project: &ProjectId,
    query: &DatasetListQuery,
) -> Result<Json<Vec<DatasetInfo>>, ApiError> {
    let datasets = state
        .store
        .catalog()
        .addons()
        .list_datasets(project)
        .await?;
    datasets
        .iter()
        .filter(|entry| matches_query(entry, query))
        .map(info)
        .collect::<Result<_, _>>()
        .map(Json)
}

fn matches_query(entry: &DatasetListing, query: &DatasetListQuery) -> bool {
    let addon_for_matches = query
        .addon_for
        .as_deref()
        .is_none_or(|parent| entry.addon_for.as_ref().map(CoreDatasetName::as_str) == Some(parent));
    match (query.dataset_profile.as_deref(), query.addon_for.as_deref()) {
        (None | Some(CONTENT_PROFILE), None) => entry.profile.is_none(),
        (Some(COMMENTS_PROFILE), _) => {
            entry.profile == Some(AddonProfile::Comments) && addon_for_matches
        }
        (None, Some(_)) => addon_for_matches,
        (Some(_), _) => false,
    }
}

fn info(entry: &DatasetListing) -> Result<DatasetInfo, ApiError> {
    let row = &entry.dataset;
    Ok(DatasetInfo {
        name: row.name.clone(),
        acl_mode: row.acl_mode,
        created_at: Timestamp::try_from(row.created_at)?,
        created_by_user_id: row.created_by.clone(),
        // The hosted listing reads `null` here even for an addon (fixture
        // `comments-setup`); the `addonFor` filter still selects by parent.
        addon_for: None,
        dataset_profile: match entry.profile {
            None => DatasetProfile::Content,
            Some(AddonProfile::Comments) => DatasetProfile::Comments,
        },
        features: Vec::new(),
        tags: Vec::new(),
    })
}

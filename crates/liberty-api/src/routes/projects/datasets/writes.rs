//! Dataset creation, edits and deletion (oracle fixture `dataset-create-delete`): `PUT|PATCH|DELETE
//! /v{v}/datasets/{dataset}` on a project host and `PUT|PATCH|DELETE
//! /v{v}/projects/{project}/datasets/{dataset}` on either host. Each runs
//! its management command (`dataset.create`, `dataset.edit`,
//! `dataset.delete`) through the pipeline as the data-plane caller the
//! route always accepted (`AuthNeed::project_management`), and answers as
//! the route always has (`DatasetAnswers`).

use std::sync::Arc;

use axum::routing::{MethodRouter, put};
use axum::{Extension, Json};
use http::StatusCode;
use liberty_core::{AclMode, AclModeError};
use liberty_manage::datasets::{Create, Delete, Edit, Embeddings, Removal, Summary, Visibility};
use liberty_wire::control::dataset::{
    CreateDatasetRequest, CreateDatasetResponse, DeleteDatasetResponse, EditDatasetRequest,
};

use super::answers::{DatasetAnswers, NotFound};
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{ApiVersion, DatasetName, JsonBody, ProjectCaller, ProjectCallerSource};
use crate::framework::{ManagementCall, MethodCommands};
use crate::routes::projects::embeddings::parse_input;
use crate::state::AppState;

/// `PUT|PATCH|DELETE` on a dataset, the caller found as `C` says: by the
/// host ([`HostCaller`](crate::extract::HostCaller)) or by the
/// `{project}` segment ([`ProjectCaller`]).
pub(in crate::routes::projects) fn dataset_route<C: ProjectCallerSource>()
-> MethodRouter<Arc<AppState>> {
    put(create::<C>).patch(edit::<C>).delete(delete::<C>)
}

/// The commands of `PUT|PATCH|DELETE` on a dataset, on either path.
pub(in crate::routes::projects) const DATASET_COMMANDS: MethodCommands = MethodCommands::NONE
    .put::<Create>()
    .patch::<Edit>()
    .delete::<Delete>();

/// `PUT`: `dataset.create`. `client.datasets.create(name)` sends no body
/// at all: the defaults.
async fn create<C: Into<ProjectCaller>>(
    _: ApiVersion,
    budget: RequestBudget,
    caller: C,
    DatasetName(dataset): DatasetName,
    Extension(call): Extension<ManagementCall>,
    body: Option<JsonBody<CreateDatasetRequest>>,
) -> Result<(StatusCode, Json<CreateDatasetResponse>), ApiError> {
    let ProjectCaller { project, .. } = caller.into();
    let request = body.map_or_else(CreateDatasetRequest::default, |JsonBody(request)| request);
    let acl_mode = visibility(request.acl_mode.as_deref())?.unwrap_or_default();
    let embeddings = match request.embeddings {
        Some(body) => {
            parse_input(&body)?;
            Embeddings {
                enabled: body.enabled,
                projection: body.projection,
            }
        }
        None => Embeddings::default(),
    };
    let answers = DatasetAnswers::new(&project, &dataset, NotFound::Project);
    let command = Create {
        project,
        dataset,
        acl_mode,
        description: request.description,
        embeddings,
    };
    let description = command.description.clone();
    let _store = StoreSlot::take(&budget).await?;
    let created = call.run_answering(command, &answers).await?;
    Ok((StatusCode::CREATED, Json(response(&created, description))))
}

/// `PATCH`: `dataset.edit` (`client.datasets.edit(name, {aclMode?,
/// description?})`); answers as `PUT` does.
async fn edit<C: Into<ProjectCaller>>(
    _: ApiVersion,
    budget: RequestBudget,
    caller: C,
    DatasetName(dataset): DatasetName,
    Extension(call): Extension<ManagementCall>,
    body: Option<JsonBody<EditDatasetRequest>>,
) -> Result<Json<CreateDatasetResponse>, ApiError> {
    let ProjectCaller { project, .. } = caller.into();
    let request = body.map_or_else(EditDatasetRequest::default, |JsonBody(request)| request);
    let answers = DatasetAnswers::new(&project, &dataset, NotFound::Dataset);
    let command = Edit {
        project,
        dataset,
        acl_mode: visibility(request.acl_mode.as_deref())?,
        description: request.description,
    };
    let _store = StoreSlot::take(&budget).await?;
    let edited = call.run_answering(command, &answers).await?;
    Ok(Json(response(&edited.summary, edited.description)))
}

/// `DELETE`: `dataset.delete`; idempotent (200 `{"deleted": true}` also
/// when the dataset is already missing, after authorization and the
/// project check; oracle `dataset-create-delete`).
async fn delete<C: Into<ProjectCaller>>(
    _: ApiVersion,
    budget: RequestBudget,
    caller: C,
    DatasetName(dataset): DatasetName,
    Extension(call): Extension<ManagementCall>,
) -> Result<Json<DeleteDatasetResponse>, ApiError> {
    let ProjectCaller { project, .. } = caller.into();
    let answers = DatasetAnswers::new(&project, &dataset, NotFound::Project);
    let _store = StoreSlot::take(&budget).await?;
    match call
        .run_answering(Delete { project, dataset }, &answers)
        .await?
    {
        Removal::Deleted | Removal::AlreadyAbsent => {
            Ok(Json(DeleteDatasetResponse { deleted: true }))
        }
    }
}

/// The visibility `aclMode` asks for (`None` when absent): `public` or
/// `private`; `custom` needs per-role grants (M5).
fn visibility(requested: Option<&str>) -> Result<Option<Visibility>, ApiError> {
    let Some(text) = requested else {
        return Ok(None);
    };
    match text.parse() {
        Ok(AclMode::Public) => Ok(Some(Visibility::Public)),
        Ok(AclMode::Private) => Ok(Some(Visibility::Private)),
        Ok(AclMode::Custom) | Err(AclModeError(_)) => Err(ApiError::BadRequest {
            kind: BadRequestKind::Validation,
            description: format!("aclMode must be \"public\" or \"private\", got {text:?}"),
        }),
    }
}

/// Sanity's `DatasetResponse`.
fn response(summary: &Summary, description: Option<String>) -> CreateDatasetResponse {
    CreateDatasetResponse {
        dataset_name: summary.name.clone(),
        acl_mode: summary.acl_mode,
        description,
    }
}

//! `GET|POST /v{v}/hooks/projects/{project}` and
//! `GET|PATCH|DELETE /v{v}/hooks/projects/{project}/{hook}`: the webhooks
//! API's shapes (`liberty_wire::manage::hooks`) over the `hook.*`
//! commands.

use std::sync::Arc;

use axum::routing::{MethodRouter, get};
use axum::{Extension, Json};
use http::StatusCode;
use http::request::Parts;
use liberty_core::WebhookId;
use liberty_manage::hooks::{Create, Delete, Get, Hook, List, Update};
use liberty_wire::manage::hooks::{
    CreateHookRequest, DeletedHook, HookAnswer, HookHeaders, HookKind, HookRule, PatchHookRequest,
};

use crate::error::{ApiError, NotFoundKind};
use crate::extract::from_parts_extractor;
use crate::extract::{ApiVersion, JsonBody, ProjectPath, param};
use crate::framework::ManagementCall;
use crate::state::AppState;

pub(super) fn collection_route() -> MethodRouter<Arc<AppState>> {
    get(list).post(create)
}

pub(super) fn item_route() -> MethodRouter<Arc<AppState>> {
    get(read).patch(edit).delete(remove)
}

async fn list(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
) -> Result<Json<Vec<HookAnswer>>, ApiError> {
    let hooks = call.run(List { project }).await?;
    Ok(Json(
        hooks.into_iter().map(|hook| wire(hook, None)).collect(),
    ))
}

async fn create(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    JsonBody(request): JsonBody<CreateHookRequest>,
) -> Result<(StatusCode, Json<HookAnswer>), ApiError> {
    let made = call.run(Create::from_wire(project, request)).await?;
    let secret = made.secret.map(|secret| secret.expose().to_owned());
    Ok((StatusCode::CREATED, Json(wire(made.hook, secret))))
}

async fn read(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    HookPath(hook): HookPath,
) -> Result<Json<HookAnswer>, ApiError> {
    let hook = call.run(Get { project, hook }).await?;
    Ok(Json(wire(hook, None)))
}

async fn edit(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    HookPath(hook): HookPath,
    JsonBody(request): JsonBody<PatchHookRequest>,
) -> Result<Json<HookAnswer>, ApiError> {
    let hook = call.run(Update::from_wire(project, hook, request)).await?;
    Ok(Json(wire(hook, None)))
}

async fn remove(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    ProjectPath(project): ProjectPath,
    HookPath(hook): HookPath,
) -> Result<Json<DeletedHook>, ApiError> {
    let id = hook.to_string();
    call.run(Delete { project, hook }).await?;
    Ok(Json(DeletedHook { id, deleted: true }))
}

/// A hook as the CLI reads it; `secret` only in the answer of its create.
fn wire(hook: Hook, secret: Option<String>) -> HookAnswer {
    HookAnswer {
        id: hook.id.to_string(),
        project_id: hook.project.to_string(),
        kind: HookKind::Document,
        name: hook.name,
        description: hook.description,
        dataset: hook.dataset,
        url: hook.url,
        http_method: hook.http_method,
        api_version: hook.api_version,
        rule: HookRule {
            on: hook.rule.on,
            filter: hook.rule.filter,
            projection: hook.rule.projection,
        },
        include_drafts: hook.include_drafts,
        include_all_versions: hook.include_all_versions,
        headers: HookHeaders(
            hook.headers
                .into_iter()
                .map(|header| (header.name, header.value))
                .collect(),
        ),
        secret,
        is_disabled: hook.disabled,
        is_disabled_by_user: hook.disabled,
        created_at: hook.created_at,
        created_by_user_id: hook.created_by,
        deleted_at: None,
    }
}

/// The `{hook}` segment. An id that cannot name a hook names none: the
/// same 404 as a missing or foreign hook, so its shape reveals nothing
/// (the reason goes to the debug log).
pub(super) struct HookPath(pub(super) WebhookId);

from_parts_extractor!(HookPath, Self::parse);

impl HookPath {
    fn parse(parts: &Parts) -> Result<Self, ApiError> {
        param(parts, "hook")?.parse().map(Self).map_err(|invalid| {
            tracing::debug!(reason = %invalid, "a hook id that names no hook");
            ApiError::NotFound(NotFoundKind::Route)
        })
    }
}

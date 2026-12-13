//! CLI deployment and readback of workspace manifests. The route table
//! requires the dedicated project permission before any body is buffered.

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get};
use http::StatusCode;
use liberty_core::{DatasetScope, DocumentId, rfc3339};
use liberty_store::{ManifestDeployment, WorkspaceManifest};
use liberty_wire::manage::schemas::{Deleted, Deploy, Manifest, Stored, Workspace};
use serde::Deserialize;
use std::sync::Arc;

use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::from_parts_extractor;
use crate::extract::{ApiVersion, JsonBody, PathDataset, param, validation};
use crate::state::AppState;

pub(super) fn collection_route() -> MethodRouter<Arc<AppState>> {
    get(list).put(deploy)
}

pub(super) fn item_route() -> MethodRouter<Arc<AppState>> {
    get(one).delete(remove)
}

struct SchemaItem {
    scope: DatasetScope,
    id: DocumentId,
}

from_parts_extractor!(SchemaItem, |parts| {
    let ApiVersion(_) = ApiVersion::from_parts(parts)?;
    let PathDataset(scope) = PathDataset::from_parts(parts)?;
    let id = param(parts, "schema").and_then(|id| parse_id(&id))?;
    Ok(Self { scope, id })
});

async fn list(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    _slot: StoreSlot,
    PathDataset(scope): PathDataset,
) -> Result<Json<Vec<Stored>>, ApiError> {
    read(&state, scope, None).await
}

async fn one(
    State(state): State<Arc<AppState>>,
    _slot: StoreSlot,
    SchemaItem { scope, id }: SchemaItem,
) -> Result<Json<Vec<Stored>>, ApiError> {
    read(&state, scope, Some(&id)).await
}

async fn read(
    state: &AppState,
    scope: DatasetScope,
    id: Option<&DocumentId>,
) -> Result<Json<Vec<Stored>>, ApiError> {
    let rows = state
        .store
        .catalog()
        .workspace_manifests(&scope, id)
        .await?;
    rows.into_iter()
        .map(|(row, created)| {
            Ok(Stored {
                id: row.id,
                kind: "system.schema",
                created_at: rfc3339(created)?,
                version: row.version,
                tag: row.tag,
                workspace: Workspace {
                    name: row.name,
                    title: row.title,
                },
                schema: row.schema,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Json)
}

async fn remove(
    State(state): State<Arc<AppState>>,
    _slot: StoreSlot,
    SchemaItem { scope, id }: SchemaItem,
) -> Result<Json<Deleted>, ApiError> {
    let deleted = state.store.catalog().remove_manifest(&scope, &id).await?;
    Ok(Json(Deleted { deleted }))
}

async fn deploy(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    budget: crate::admission::RequestBudget,
    PathDataset(scope): PathDataset,
    JsonBody(Deploy {
        schemas: [manifest],
    }): JsonBody<Deploy>,
) -> Result<StatusCode, ApiError> {
    let input = validate(manifest)?;
    let _slot = StoreSlot::take(&budget).await?;
    match state
        .store
        .catalog()
        .deploy_manifest(&scope, &input)
        .await?
    {
        ManifestDeployment::Applied => Ok(StatusCode::NO_CONTENT),
        ManifestDeployment::NameCollision => Err(validation(
            "another workspace owns this normalized schema ID".into(),
        )),
        ManifestDeployment::CapacityExceeded => Err(validation(
            "workspace schema storage limit exceeded for this dataset".into(),
        )),
    }
}

#[derive(Deserialize)]
struct Declaration {
    name: String,
    #[serde(rename = "type")]
    kind: String,
}

/// Check the manifest envelope, preserving type declarations and custom
/// extensions verbatim. This server never evaluates Studio code.
fn validate(input: Manifest) -> Result<WorkspaceManifest, ApiError> {
    let Workspace { name, title } = input.workspace;
    if input.version != "2025-05-01" {
        return Err(validation("unsupported workspace schema version".into()));
    }
    if name.is_empty() || name.contains('\0') || title.as_ref().is_some_and(|s| s.contains('\0')) {
        return Err(validation("invalid schema workspace name or title".into()));
    }
    let id = schema_id(&name, input.tag.as_deref())?;
    let declarations: Vec<Declaration> =
        serde_json::from_str(input.schema.get()).map_err(|error| {
            validation(format!(
                "schema must be an array of named type declarations at line {}, column {}",
                error.line(),
                error.column()
            ))
        })?;
    if declarations
        .iter()
        .any(|entry| entry.name.is_empty() || entry.kind.is_empty())
    {
        return Err(validation("schema type and name must be nonempty".into()));
    }
    Ok(WorkspaceManifest {
        id,
        name,
        title,
        version: input.version,
        tag: input.tag,
        schema: Box::<str>::from(input.schema).into_string(),
    })
}

/// Match the pinned Studio's non-Unicode JavaScript regexp replacement:
/// one underscore per unsupported UTF-16 code unit, including surrogate pairs.
fn schema_id(name: &str, tag: Option<&str>) -> Result<DocumentId, ApiError> {
    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let mut id = String::from("_.schemas.");
    id.extend(
        name.encode_utf16()
            .map(|unit| match char::from_u32(u32::from(unit)) {
                Some(c) if valid(c) => c,
                _ => '_',
            }),
    );
    if let Some(tag) = tag {
        if tag.is_empty() || tag.starts_with('-') || !tag.chars().all(valid) {
            return Err(validation("invalid schema tag".into()));
        }
        id.push_str(".tag.");
        id.push_str(tag);
    }
    parse_id(&id)
}

fn parse_id(id: &str) -> Result<DocumentId, ApiError> {
    id.parse()
        .map_err(|error| validation(format!("invalid schema ID: {error}")))
}

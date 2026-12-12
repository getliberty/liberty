//! The upload handler: streams the body into `UploadService`. Human
//! review: authz and limits.
//!
//! Flow: the caller (401 when anonymous or when its token is not valid for
//! the host's project) → the API version, the `{kind}`, the query and the
//! `Content-Type` (400) → the dataset (404, under a store slot) → the
//! caller's write grants (403 before any of the body is read when their
//! `create` cannot allow the asset's `_type`) → the body, streamed into
//! the upload service, which counts it against the upload limits (413 the
//! moment it passes one) and stores it → a commit permit (429, as mutate)
//! → the document, created through the commit path, which enforces the
//! grants on the document itself, a deduplicated one included (403) →
//! `{"document": …}`, 200 for a new and a deduplicated upload alike (plan
//! Q8). A refused commit answers as mutate's does.

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};
use futures_util::TryStreamExt as _;
use http::{Method, Uri};
use liberty_assets::{AssetError, BodyStream, Created, DocumentsError, Uploader};
use liberty_core::DatasetScope;
use liberty_wire::UploadResponse;

use super::upload_request::UploadHead;
use crate::admission::RequestBudget;
use crate::admission::store_slot::StoreSlot;
use crate::error::ApiError;
use crate::extract::{HostCaller, ProjectCaller};
use crate::framework::ResolvedCommitAccess;
use crate::routes::data::commit::{WriteEndpoint, author, commit_error};
use crate::state::AppState;
use crate::telemetry;

/// `POST /v{version}/assets/{kind}/{dataset}`.
pub(super) async fn upload(
    State(state): State<Arc<AppState>>,
    budget: RequestBudget,
    caller: HostCaller,
    UploadHead {
        version,
        dataset,
        request,
    }: UploadHead,
    uri: Uri,
    body: Body,
) -> Result<Response, ApiError> {
    let ProjectCaller { project, identity } = caller.into();
    let author = author(&identity, &project)?;
    let Some(uploads) = &state.uploads else {
        return Err(ApiError::NotImplemented {
            method: Method::POST,
            path: uri.path().to_owned(),
        });
    };
    let scope = DatasetScope { project, dataset };
    let (handle, access) = {
        let _slot = StoreSlot::take(&budget).await?;
        let handle = state.store.dataset(&scope).await?;
        if state.store.is_mirrored(&handle).await? {
            return Err(liberty_store::StoreError::ReadOnlyMirrorReplica(scope).into());
        }
        let access = ResolvedCommitAccess::resolve(&state.grants, &handle, &identity.0).await?;
        (handle, access)
    };
    let creatable = request.kind.document_type();
    if !access.write_grants.create_grant().may_allow_type(creatable) {
        return Err(AssetError::Forbidden.into());
    }
    let uploader = Uploader {
        author,
        write_grants: access.write_grants,
        api_version: version,
    };
    let prepared = uploads.prepare(&handle, request, stream(body)).await?;
    let _permit = state.commit_permits.try_acquire(&scope)?;
    let commit = uploads.commit(&handle, prepared, &uploader);
    let outcome = telemetry::timed_commit(state.telemetry.recorder(), commit)
        .await
        .map_err(|error| refused(error, &state))?;
    let (Created::New(document) | Created::Existing(document)) = outcome.document;
    let document = serde_json::to_value(document.as_value())
        .map_err(|error| ApiError::internal(format!("asset document to JSON: {error}")))?;
    Ok(Json(UploadResponse { document }).into_response())
}

/// A commit the store refused answers as mutate's does (the upload commits
/// one `createIfNotExists`, under a transaction id the client did not
/// name); every other failure by its own mapping.
fn refused(error: AssetError, state: &AppState) -> ApiError {
    match error {
        AssetError::Documents(DocumentsError::Commit(error)) => commit_error(
            *error,
            WriteEndpoint::Mutate,
            None,
            state.limits.request_timeout,
        ),
        other => other.into(),
    }
}

/// The request body as the upload service reads it: chunk by chunk, never
/// buffered here (the endpoint's body limit is `BodyLimit::Upload`).
fn stream(body: Body) -> BodyStream {
    Box::pin(body.into_data_stream().map_err(std::io::Error::other))
}

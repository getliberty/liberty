//! `GET /v{v}/data/history/{dataset}/documents/{ids}`: the documents as they stood right after a revision, as the last
//! transaction committed at or before a `time` left them, or at their
//! `lastRevision` (current body when live, or body right before deletion
//! when deleted); ids that did not exist then (or were deleted beyond
//! retention) are absent (Studio matches by `_id`). Studio sends the
//! published id, the draft and a version together, comma-separated.

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use liberty_store::HistoryPoint;
use liberty_wire::{DocumentsParams, DocumentsPoint, HistoryDocumentsResponse};
use serde_json::value::RawValue;

use super::request::{HistoryRequest, document_ids};
use crate::error::{ApiError, BadRequestKind};
use crate::extract::{RawIds, RawQuery};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::routes::data::engine::whole_json_response;
use crate::state::AppState;

/// The documents endpoint.
pub(super) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/history/{dataset}/documents/{ids}",
    Scope::Dataset,
    AuthNeed::History,
    route,
)
.compressed();

fn route() -> MethodRouter<Arc<AppState>> {
    get(documents)
}

async fn documents(
    State(state): State<Arc<AppState>>,
    history: HistoryRequest,
    RawQuery(pairs): RawQuery,
    RawIds(raw): RawIds,
) -> Result<Response, ApiError> {
    let (caller, read) = history.caller_for_reply(&state).await?;
    let point = match DocumentsParams::parse(&pairs)?.point {
        DocumentsPoint::Revision(rev) => HistoryPoint::Revision(rev),
        DocumentsPoint::Time(time) => HistoryPoint::Time(time),
        DocumentsPoint::LastRevision => HistoryPoint::LastRevision,
    };
    let ids = document_ids(&raw, state.request_limits.max_doc_ids)?;
    let found = state
        .store
        .documents_at(&caller.ds, caller.access, &ids, &point)
        .await?;
    let share = usize::try_from(history.budget.result_memory.share())
        .map_err(|error| ApiError::internal(format!("result memory share: {error}")))?;
    let mut total_bytes = 0usize;
    let mut documents = Vec::with_capacity(found.len());
    for body in found {
        let json = body.to_json_string();
        total_bytes = total_bytes.saturating_add(json.len());
        if total_bytes > share {
            return Err(too_large());
        }
        let raw_doc = RawValue::from_string(json)
            .map_err(|error| ApiError::internal(format!("history document: {error}")))?;
        documents.push(raw_doc);
    }
    let held = read.json(HistoryDocumentsResponse { documents }, too_large)?;
    Ok(whole_json_response(
        held,
        history.budget.started,
        &state.limits,
    ))
}

fn too_large() -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description: "History documents exceed the response size limit".to_owned(),
    }
}

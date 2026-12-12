//! `GET /v{v}/data/history/{dataset}/events/releases/{id}`: the release's
//! activity events, newest first, as an array with an opaque `nextCursor` (`""`
//! on the last page). Reuses [`HistoryRequest`], [`EventsParams`] and the store
//! history events pipeline.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use liberty_core::{ReleaseId, Rev, SYSTEM_IDENTITY};
use liberty_store::{
    ReleaseActivityEvent, ReleaseActivityKind, ReleaseEventsPage, ReleaseEventsRequest,
};
use liberty_wire::{ReleaseEvent, ReleaseEventKind, ReleaseEventsResponse};

use super::request::{DEFAULT_EVENTS_LIMIT, EventsCall, parse_events_field};
use crate::error::{ApiError, BadRequestKind};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The release activity events endpoint.
pub(super) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/history/{dataset}/events/releases/{id}",
    Scope::Dataset,
    AuthNeed::History,
    route,
)
.compressed();

fn route() -> MethodRouter<Arc<AppState>> {
    get(handle_release_events)
}

async fn handle_release_events(
    State(state): State<Arc<AppState>>,
    call: EventsCall,
) -> Result<Response, ApiError> {
    let (caller, store, params) = call.open(&state).await?;
    let release: ReleaseId =
        parse_events_field(&call.id, "release id", BadRequestKind::Validation)?;
    let before = params
        .next_cursor
        .as_deref()
        .map(|text| parse_events_field(text, "nextCursor", BadRequestKind::HttpBadRequest))
        .transpose()?;
    let request = ReleaseEventsRequest {
        release: release.clone(),
        limit: params.limit.unwrap_or(DEFAULT_EVENTS_LIMIT),
        before,
    };
    let page = state
        .store
        .release_events(&caller.ds, caller.access, &request)
        .await?;
    drop(store);
    Ok(Json(response(&release, page)).into_response())
}

fn response(release: &ReleaseId, page: ReleaseEventsPage) -> ReleaseEventsResponse {
    ReleaseEventsResponse {
        events: page.events.into_iter().map(|e| wire(release, e)).collect(),
        next_cursor: page.next.map_or_else(String::new, |c| c.to_string()),
    }
}

fn wire(release: &ReleaseId, event: ReleaseActivityEvent) -> ReleaseEvent {
    let revision_id = Rev::from(event.txn);
    let kind = match event.kind {
        ReleaseActivityKind::CreateRelease => ReleaseEventKind::CreateRelease,
        ReleaseActivityKind::ScheduleRelease { publish_at } => ReleaseEventKind::ScheduleRelease {
            publish_at: publish_at.event_text(),
        },
        ReleaseActivityKind::UnscheduleRelease => ReleaseEventKind::UnscheduleRelease,
        ReleaseActivityKind::PublishRelease => ReleaseEventKind::PublishRelease,
        ReleaseActivityKind::ArchiveRelease => ReleaseEventKind::ArchiveRelease,
        ReleaseActivityKind::UnarchiveRelease => ReleaseEventKind::UnarchiveRelease,
        ReleaseActivityKind::AddDocument {
            document_id,
            document_type,
            version_id,
        } => ReleaseEventKind::AddDocumentToRelease {
            document_id,
            document_type,
            version_id,
            revision_id: revision_id.clone(),
            version_revision_id: revision_id,
        },
        ReleaseActivityKind::DiscardDocument {
            document_id,
            document_type,
            version_id,
            version_revision,
        } => ReleaseEventKind::DiscardDocumentFromRelease {
            document_id,
            document_type,
            version_id,
            version_revision_id: version_revision,
        },
    };
    ReleaseEvent {
        timestamp: event.committed_at.event_text(),
        author: event.author.unwrap_or_else(|| SYSTEM_IDENTITY.to_owned()),
        release_name: release.clone(),
        kind,
    }
}

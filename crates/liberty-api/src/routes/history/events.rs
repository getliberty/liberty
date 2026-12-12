//! `GET /v{v}/data/history/{dataset}/events/documents/{id}`: the shown id's lifecycle events, newest first, under
//! `events[<id>]`, with an opaque `nextCursor` (`""` on the last page).
//! Studio asks on every document open; its footer status after a publish
//! reads the first event.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get};
use liberty_core::{DocumentId, DocumentVariant, ReleaseId, Rev, SYSTEM_IDENTITY};
use liberty_store::{
    DocumentEvent, DocumentEventKind, EventsPage, EventsRequest, PublishCause as StorePublishCause,
    ScheduleState as StoreScheduleState, Seq,
};
use liberty_wire::{EventKind, HistoryEventsResponse, PublishCause, ScheduleState};

use super::request::{DEFAULT_EVENTS_LIMIT, EventsCall, parse_events_field};
use crate::error::{ApiError, BadRequestKind};
use crate::framework::{AuthNeed, EndpointSpec, Scope};
use crate::state::AppState;

/// The events endpoint.
pub(super) const ENDPOINT: EndpointSpec = EndpointSpec::route(
    "/{version}/data/history/{dataset}/events/documents/{id}",
    Scope::Dataset,
    AuthNeed::History,
    route,
)
.compressed();

fn route() -> MethodRouter<Arc<AppState>> {
    get(events)
}

async fn events(
    State(state): State<Arc<AppState>>,
    call: EventsCall,
) -> Result<Response, ApiError> {
    let (caller, store, params) = call.open(&state).await?;
    let request = EventsRequest {
        id: parse_events_field(&call.id, "document id", BadRequestKind::Validation)?,
        limit: params.limit.unwrap_or(DEFAULT_EVENTS_LIMIT),
        before: params
            .next_cursor
            .as_deref()
            .map(|t| parse_events_field::<u64>(t, "nextCursor", BadRequestKind::HttpBadRequest))
            .transpose()?
            .map(Seq::from),
    };
    let page = state
        .store
        .document_events(&caller.ds, caller.access, &request)
        .await?;
    drop(store);
    Ok(Json(response(&request.id, page)).into_response())
}

/// The wire answer for `id`'s page.
fn response(id: &DocumentId, page: EventsPage) -> HistoryEventsResponse {
    let events: Vec<_> = page
        .events
        .into_iter()
        .map(|event| wire(id, event))
        .collect();
    // No events, no key: `{"events":{}}` (fixture `history-events`).
    let events = (!events.is_empty())
        .then(|| (id.clone(), events))
        .into_iter()
        .collect();
    HistoryEventsResponse {
        events,
        next_cursor: page
            .next
            .map_or_else(String::new, |seq| seq.get().to_string()),
    }
}

/// One event as Studio reads it (S/core/store/events/types.ts).
fn wire(id: &DocumentId, event: DocumentEvent) -> liberty_wire::DocumentEvent {
    let document_id = id.published();
    let kind = wire_kind(document_id, event.txn, event.kind);
    liberty_wire::DocumentEvent {
        timestamp: event.committed_at.event_text(),
        author: event.author.unwrap_or_else(|| SYSTEM_IDENTITY.to_owned()),
        kind,
    }
}

fn wire_kind(
    document_id: DocumentId,
    txn: liberty_core::TransactionId,
    kind: DocumentEventKind,
) -> EventKind {
    use DocumentEventKind as K;
    let revision_id = Rev::from(txn.clone());
    match kind {
        K::CreateVersion { version } => create_version(document_id, version, txn),
        K::DeleteVersion {
            version,
            version_revision,
        } => delete_version(document_id, version, version_revision),
        K::Publish {
            version,
            version_revision,
            cause,
        } => publish(document_id, revision_id, version, version_revision, cause),
        K::Unpublish {
            version,
            version_revision,
        } => unpublish(document_id, version, version_revision),
        K::ScheduleVersion {
            release: release_id,
            version,
            version_revision,
            state,
            publish_at,
        } => schedule_event(
            document_id,
            release_id,
            version,
            version_revision,
            state,
            publish_at,
        ),
        K::UnscheduleVersion {
            release: release_id,
            version: version_id,
            version_revision: version_revision_id,
        } => EventKind::UnscheduleDocumentVersion {
            document_id,
            release_id,
            version_id,
            version_revision_id,
        },
        K::DeleteGroup => EventKind::DeleteDocumentGroup { document_id },
        K::CreateLive => EventKind::CreateLiveDocument {
            document_id,
            revision_id,
        },
        K::UpdateLive => EventKind::UpdateLiveDocument {
            document_id,
            revision_id,
        },
    }
}

fn create_version(
    document_id: DocumentId,
    version_id: DocumentId,
    version_revision_id: liberty_core::TransactionId,
) -> EventKind {
    EventKind::CreateDocumentVersion {
        document_id,
        release_id: release(&version_id),
        version_id,
        version_revision_id,
        revision_id: None,
        parent_id: None,
    }
}

fn delete_version(
    document_id: DocumentId,
    version_id: DocumentId,
    version_revision_id: Rev,
) -> EventKind {
    EventKind::DeleteDocumentVersion {
        document_id,
        release_id: release(&version_id),
        version_id,
        version_revision_id,
    }
}

fn unpublish(
    document_id: DocumentId,
    version_id: DocumentId,
    version_revision_id: Rev,
) -> EventKind {
    EventKind::UnpublishDocument {
        document_id,
        release_id: release(&version_id),
        version_id,
        version_revision_id,
    }
}

/// A publish of `version`. A draft is published by the publish action,
/// which Studio reads with the draft's last revision; a release version
/// is published with its release (Studio resolves `@release:<id>` and
/// draws the badge from `releaseId`), and Studio documents no
/// `versionRevisionId` for a publish the publish action did not cause
/// (S/core/store/events/types.ts).
fn publish(
    document_id: DocumentId,
    revision: Rev,
    version: DocumentId,
    version_revision: Rev,
    cause: StorePublishCause,
) -> EventKind {
    let release_id = release(&version);
    let publish_cause = match cause {
        StorePublishCause::Document => PublishCause::DocumentPublish,
        StorePublishCause::Release => PublishCause::ReleasePublish,
        StorePublishCause::ReleaseSchedule => PublishCause::ReleaseSchedule,
    };
    let version_revision_id = match cause {
        StorePublishCause::Document => Some(version_revision),
        StorePublishCause::Release | StorePublishCause::ReleaseSchedule => None,
    };
    EventKind::PublishDocumentVersion {
        document_id,
        revision_id: revision,
        version_id: version,
        version_revision_id,
        release_id,
        publish_cause,
        contributors: None,
    }
}

fn schedule_event(
    document_id: DocumentId,
    release_id: ReleaseId,
    version_id: DocumentId,
    version_revision_id: Rev,
    state: StoreScheduleState,
    publish_at: liberty_core::Timestamp,
) -> EventKind {
    EventKind::ScheduleDocumentVersion {
        document_id,
        release_id,
        version_id,
        version_revision_id,
        state: match state {
            StoreScheduleState::Pending => ScheduleState::Pending,
            StoreScheduleState::Unscheduled => ScheduleState::Unscheduled,
            StoreScheduleState::Published => ScheduleState::Published,
        },
        publish_at: publish_at.event_text(),
    }
}

/// The release of a version id.
fn release(id: &DocumentId) -> Option<ReleaseId> {
    match id.variant() {
        DocumentVariant::Version(release) => Some(release.clone()),
        DocumentVariant::Published | DocumentVariant::Draft => None,
    }
}

#[cfg(test)]
mod tests;

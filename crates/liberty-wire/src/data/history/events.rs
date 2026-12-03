//! `GET /v{v}/data/history/{dataset}/events/documents/{id}` response: the document's lifecycle events, newest first,
//! and an opaque cursor (`""` on the last page). Which events an id lists
//! and how the cursor is formed are OQ-16; the shapes follow Studio's
//! types.

use std::collections::HashMap;

use liberty_core::{DocumentId, ReleaseId, Rev, TransactionId};
use serde::{Deserialize, Serialize};

/// The events answer: the requested id's events under `events[<id>]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEventsResponse {
    /// Events per requested id (Studio asks for one), newest first.
    pub events: HashMap<DocumentId, Vec<DocumentEvent>>,
    /// The next page's cursor; `""` ends paging.
    pub next_cursor: String,
}

/// One event: when, by whom, and what.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentEvent {
    /// The transaction time, ISO 8601 UTC.
    pub timestamp: String,
    /// The user id of the author.
    pub author: String,
    /// What happened (the `type` field and its own fields).
    #[serde(flatten)]
    pub kind: EventKind,
}

/// What an event records, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum EventKind {
    /// A draft or version came into existence.
    #[serde(rename_all = "camelCase")]
    CreateDocumentVersion {
        /// The published id of the group.
        document_id: DocumentId,
        /// The draft or version id.
        version_id: DocumentId,
        /// The transaction that created it.
        version_revision_id: TransactionId,
        /// The release, for a version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release_id: Option<ReleaseId>,
        /// The published `_rev` it was copied from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision_id: Option<Rev>,
        /// The revision it was created from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_id: Option<Rev>,
    },
    /// A draft was discarded or a version deleted.
    #[serde(rename_all = "camelCase")]
    DeleteDocumentVersion {
        /// The published id of the group.
        document_id: DocumentId,
        /// The draft or version id.
        version_id: DocumentId,
        /// Its last `_rev` (its last edit's revision), which Studio's
        /// `removeDupes` matches against the edit (OQ-16; unverified
        /// against the hosted API, which needs an oracle fixture).
        version_revision_id: Rev,
        /// The release, for a version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release_id: Option<ReleaseId>,
    },
    /// A draft or version was published.
    #[serde(rename_all = "camelCase")]
    PublishDocumentVersion {
        /// The published id.
        document_id: DocumentId,
        /// The new published `_rev`.
        revision_id: Rev,
        /// The draft or version published.
        version_id: DocumentId,
        /// The version's last `_rev` (publish action only).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version_revision_id: Option<Rev>,
        /// The release, when a release published it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release_id: Option<ReleaseId>,
        /// What published it.
        publish_cause: PublishCause,
        /// The user ids that edited the version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contributors: Option<Vec<String>>,
    },
    /// The published document was removed (and a draft made from it).
    #[serde(rename_all = "camelCase")]
    UnpublishDocument {
        /// The published id.
        document_id: DocumentId,
        /// The draft or version that holds it now.
        version_id: DocumentId,
        /// That draft's or version's `_rev`.
        version_revision_id: Rev,
        /// The release, inside a release.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release_id: Option<ReleaseId>,
    },
    /// The version's release was scheduled.
    #[serde(rename_all = "camelCase")]
    ScheduleDocumentVersion {
        /// The published id.
        document_id: DocumentId,
        /// The release.
        release_id: ReleaseId,
        /// The version id.
        version_id: DocumentId,
        /// The version's `_rev`.
        version_revision_id: Rev,
        /// Where the schedule stands.
        state: ScheduleState,
        /// When it publishes, ISO 8601.
        publish_at: String,
    },
    /// The version's release was unscheduled.
    #[serde(rename_all = "camelCase")]
    UnscheduleDocumentVersion {
        /// The published id.
        document_id: DocumentId,
        /// The release.
        release_id: ReleaseId,
        /// The version id.
        version_id: DocumentId,
        /// The version's `_rev`.
        version_revision_id: Rev,
    },
    /// The whole group was deleted.
    #[serde(rename_all = "camelCase")]
    DeleteDocumentGroup {
        /// The published id.
        document_id: DocumentId,
    },
    /// The published document was created directly (live edit, API).
    #[serde(rename_all = "camelCase")]
    CreateLiveDocument {
        /// The published id.
        document_id: DocumentId,
        /// Its new `_rev`.
        revision_id: Rev,
    },
    /// The published document was written directly.
    #[serde(rename_all = "camelCase")]
    UpdateLiveDocument {
        /// The published id.
        document_id: DocumentId,
        /// Its new `_rev`.
        revision_id: Rev,
    },
}

/// What published a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublishCause {
    /// The publish action.
    #[serde(rename = "document.publish")]
    DocumentPublish,
    /// A release published.
    #[serde(rename = "release.publish")]
    ReleasePublish,
    /// A scheduled release published.
    #[serde(rename = "release.schedule")]
    ReleaseSchedule,
}

/// The state of a scheduled version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScheduleState {
    /// Waiting for `publishAt`.
    Pending,
    /// Unscheduled since.
    Unscheduled,
    /// Published.
    Published,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn studio_mock_events_round_trip() {
        let wire = json!({"events": {"a": [
            {"type": "publishDocumentVersion", "timestamp": "2026-12-02T10:00:01Z",
             "author": "p-abc", "documentId": "a", "revisionId": "tx2",
             "versionId": "drafts.a", "versionRevisionId": "tx1",
             "publishCause": "document.publish"},
            {"type": "createDocumentVersion", "timestamp": "2026-12-02T10:00:00Z",
             "author": "p-abc", "documentId": "a", "versionId": "drafts.a",
             "versionRevisionId": "tx1"}
        ]}, "nextCursor": ""});
        let body: HistoryEventsResponse = serde_json::from_value(wire.clone()).unwrap();
        let events = body.events.values().next().unwrap();
        assert!(matches!(
            events[0].kind,
            EventKind::PublishDocumentVersion {
                publish_cause: PublishCause::DocumentPublish,
                ..
            }
        ));
        assert_eq!(serde_json::to_value(&body).unwrap(), wire);
    }
}

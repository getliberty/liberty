//! `GET /v{v}/data/history/{dataset}/events/releases/{id}` response: the
//! release's activity events, newest first, and an opaque `nextCursor` (`""` on
//! the last page). Shapes match Studio's `ReleaseEvent` union
//! (`S/core/releases/tool/detail/events/types.ts`, `getReleaseActivityEvents.ts`).

use liberty_core::{DocumentId, ReleaseId, Rev};
use serde::{Deserialize, Serialize};

/// The release activity events answer: an array of events newest-first and
/// the next-page cursor (`""` on the last page).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseEventsResponse {
    /// Events for the requested release, newest first.
    pub events: Vec<ReleaseEvent>,
    /// The next page's cursor; `""` ends paging.
    pub next_cursor: String,
}

/// One release activity event: when, by whom, for which release, and what
/// happened (Studio adds `id` and `origin` client-side in `addEventData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseEvent {
    /// The transaction time, ISO 8601 UTC.
    pub timestamp: String,
    /// The user id of the author.
    pub author: String,
    /// The release id (`r` of `_.releases.<r>`).
    pub release_name: ReleaseId,
    /// What happened (the `type` field and its variant-specific fields).
    #[serde(flatten)]
    pub kind: ReleaseEventKind,
}

/// What a release activity event records, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ReleaseEventKind {
    /// The release document was created.
    CreateRelease,
    /// The release was scheduled for future publishing.
    #[serde(rename_all = "camelCase")]
    ScheduleRelease {
        /// When the release is scheduled to publish, ISO 8601 UTC.
        publish_at: String,
    },
    /// The release was unscheduled back to active.
    UnscheduleRelease,
    /// The release was published.
    PublishRelease,
    /// The release was archived.
    ArchiveRelease,
    /// The release was unarchived back to active.
    UnarchiveRelease,
    /// A document version was added to the release.
    #[serde(rename_all = "camelCase")]
    AddDocumentToRelease {
        /// The published id of the document.
        document_id: DocumentId,
        /// The document's `_type`.
        document_type: String,
        /// The version document id (`versions.<release>.<documentId>`).
        version_id: DocumentId,
        /// The document revision id.
        revision_id: Rev,
        /// The version document's `_rev` created by this transaction.
        version_revision_id: Rev,
    },
    /// A document version was discarded from the release.
    #[serde(rename_all = "camelCase")]
    DiscardDocumentFromRelease {
        /// The published id of the document.
        document_id: DocumentId,
        /// The document's `_type`.
        document_type: String,
        /// The version document id (`versions.<release>.<documentId>`).
        version_id: DocumentId,
        /// The version document's last `_rev` before discard.
        version_revision_id: Rev,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn studio_release_events_round_trip() {
        let wire = json!({
            "events": [
                {
                    "type": "publishRelease",
                    "author": "author1",
                    "timestamp": "2024-12-05T00:00:00Z",
                    "releaseName": "release1"
                },
                {
                    "type": "unscheduleRelease",
                    "author": "author1",
                    "timestamp": "2024-12-04T18:00:00Z",
                    "releaseName": "release1"
                },
                {
                    "type": "scheduleRelease",
                    "author": "author1",
                    "timestamp": "2024-12-04T12:00:00Z",
                    "releaseName": "release1",
                    "publishAt": "2024-12-10T00:00:00Z"
                },
                {
                    "type": "discardDocumentFromRelease",
                    "author": "author1",
                    "timestamp": "2024-12-04T06:00:00Z",
                    "releaseName": "release1",
                    "documentId": "bar",
                    "documentType": "post",
                    "versionId": "versions.release1.bar",
                    "versionRevisionId": "rev2"
                },
                {
                    "type": "addDocumentToRelease",
                    "author": "author1",
                    "timestamp": "2024-12-04T00:00:00Z",
                    "releaseName": "release1",
                    "documentId": "foo",
                    "documentType": "author",
                    "versionId": "versions.release1.foo",
                    "revisionId": "rev1",
                    "versionRevisionId": "rev1"
                },
                {
                    "type": "unarchiveRelease",
                    "author": "author1",
                    "timestamp": "2024-12-03T12:00:00Z",
                    "releaseName": "release1"
                },
                {
                    "type": "archiveRelease",
                    "author": "author1",
                    "timestamp": "2024-12-03T06:00:00Z",
                    "releaseName": "release1"
                },
                {
                    "type": "createRelease",
                    "author": "author1",
                    "timestamp": "2024-12-03T00:00:00Z",
                    "releaseName": "release1"
                }
            ],
            "nextCursor": "42:versions.release1.foo"
        });
        let parsed: ReleaseEventsResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(parsed.events.len(), 8);
        assert_eq!(parsed.next_cursor, "42:versions.release1.foo");
        assert_eq!(serde_json::to_value(&parsed).unwrap(), wire);
    }
}

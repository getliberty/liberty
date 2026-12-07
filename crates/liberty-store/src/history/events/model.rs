//! A document's lifecycle events as the store derives them: typed, wire-free; `liberty-api` spells them.

use std::num::NonZeroUsize;

use liberty_core::{DocumentId, ReleaseId, Rev, Timestamp, TransactionId};

use crate::log::Seq;

/// Which events to read: those `id` shows, newest first, at most `limit`,
/// older than `before` (a page's [`EventsPage::next`]) when given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventsRequest {
    /// The id the events are for: published, draft or version.
    pub id: DocumentId,
    /// The page size.
    pub limit: NonZeroUsize,
    /// Only events before this log position.
    pub before: Option<Seq>,
}

/// One page of events, newest first.
#[derive(Debug, Clone)]
pub struct EventsPage {
    /// The events.
    pub events: Vec<DocumentEvent>,
    /// Where the next (older) page starts; `None` on the last page.
    pub next: Option<Seq>,
}

/// One event: the transaction that caused it and what it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentEvent {
    /// The transaction's log position.
    pub seq: Seq,
    /// The transaction (the `_rev` it gave every document it wrote).
    pub txn: TransactionId,
    /// When it committed.
    pub committed_at: Timestamp,
    /// Who committed it (`None`: an import without an author).
    pub author: Option<String>,
    /// What happened.
    pub kind: DocumentEventKind,
}

/// What triggered a [`DocumentEventKind::Publish`] event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishCause {
    /// A draft publish action (`document.publish`).
    Document,
    /// A manual release publish (`release.publish`).
    Release,
    /// A scheduled release publish (`release.schedule`).
    ReleaseSchedule,
}

/// The current state of a [`DocumentEventKind::ScheduleVersion`] event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleState {
    /// Still scheduled, waiting for `publish_at`.
    Pending,
    /// Unscheduled after this schedule event.
    Unscheduled,
    /// Published after this schedule event.
    Published,
}

/// What an event records. The published document's new `_rev`
/// (`revisionId`) is always the event's transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentEventKind {
    /// The draft or version `version` came into existence.
    CreateVersion {
        /// The draft or version id.
        version: DocumentId,
    },
    /// The draft or version `version` was deleted on its own.
    DeleteVersion {
        /// The draft or version id.
        version: DocumentId,
        /// Its last `_rev` (its last edit's revision), as Studio's
        /// `removeDupes` reads it (OQ-16).
        version_revision: Rev,
    },
    /// `version` was published: the transaction wrote the published
    /// document and deleted `version`.
    Publish {
        /// The draft or version published.
        version: DocumentId,
        /// Its last `_rev` before the publish.
        version_revision: Rev,
        /// What triggered the publish (`document.publish`, `release.publish`,
        /// or `release.schedule`).
        cause: PublishCause,
    },
    /// The published document was deleted while `version` holds the
    /// content (created from it in the same transaction, or kept).
    Unpublish {
        /// The draft or version left.
        version: DocumentId,
        /// Its `_rev` right after the transaction.
        version_revision: Rev,
    },
    /// The release holding `version` was scheduled.
    ScheduleVersion {
        /// The release that was scheduled.
        release: ReleaseId,
        /// The version id (`versions.<release>.<pub>`).
        version: DocumentId,
        /// The version's `_rev` at the time of scheduling.
        version_revision: Rev,
        /// The current state of this schedule.
        state: ScheduleState,
        /// When the release is or was scheduled to publish.
        publish_at: Timestamp,
    },
    /// The release holding `version` was unscheduled.
    UnscheduleVersion {
        /// The release that was unscheduled.
        release: ReleaseId,
        /// The version id (`versions.<release>.<pub>`).
        version: DocumentId,
        /// The version's `_rev` at the time of unscheduling.
        version_revision: Rev,
    },
    /// The published document was deleted with every draft and version.
    DeleteGroup,
    /// The published document was created without a publish.
    CreateLive,
    /// The published document was written without a publish.
    UpdateLive,
}

impl DocumentEventKind {
    /// The draft or version the event names, if any.
    pub fn version(&self) -> Option<&DocumentId> {
        match self {
            Self::CreateVersion { version }
            | Self::DeleteVersion { version, .. }
            | Self::Publish { version, .. }
            | Self::Unpublish { version, .. }
            | Self::ScheduleVersion { version, .. }
            | Self::UnscheduleVersion { version, .. } => Some(version),
            Self::DeleteGroup | Self::CreateLive | Self::UpdateLive => None,
        }
    }
}

/// The transaction fields every event of one transaction shares.
pub(super) fn event(
    seq: Seq,
    txn: &TransactionId,
    committed_at: Timestamp,
    author: Option<&String>,
    kind: DocumentEventKind,
) -> DocumentEvent {
    DocumentEvent {
        seq,
        txn: txn.clone(),
        committed_at,
        author: author.cloned(),
        kind,
    }
}

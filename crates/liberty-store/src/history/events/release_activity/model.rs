//! Domain model for release activity events derived from the sequenced log:
//! typed, wire-free; `liberty-api` spells them into `liberty-wire` DTOs.

use std::fmt;
use std::num::NonZeroUsize;
use std::str::FromStr;

use liberty_core::{DocumentId, ReleaseId, Rev, Timestamp, TransactionId};

use crate::log::Seq;

/// Opaque keyset cursor for [`ReleaseEventsPage`], ordering events strictly
/// newest-first by `(seq DESC, doc_id DESC)` so multi-document transactions
/// never split or duplicate across pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseEventsCursor {
    /// Log sequence number of the last returned event.
    pub seq: Seq,
    /// Document id (`_.releases.<r>` or `versions.<r>.<id>`) of the last
    /// returned event.
    pub doc_id: String,
}

impl fmt::Display for ReleaseEventsCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.seq.get(), self.doc_id)
    }
}

/// Invalid [`ReleaseEventsCursor`] text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseEventsCursorError {
    /// Missing `<seq>:<docId>` separator or empty document id.
    #[error("release events cursor must have the form <seq>:<docId>")]
    Format,
    /// Sequence prefix was not a valid non-negative integer.
    #[error("invalid sequence in release events cursor: {0}")]
    Sequence(#[from] std::num::ParseIntError),
}

impl FromStr for ReleaseEventsCursor {
    type Err = ReleaseEventsCursorError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (seq_str, doc_id) = text
            .split_once(':')
            .ok_or(ReleaseEventsCursorError::Format)?;
        if doc_id.is_empty() {
            return Err(ReleaseEventsCursorError::Format);
        }
        let seq = Seq::from(seq_str.parse::<u64>()?);
        Ok(Self {
            seq,
            doc_id: doc_id.to_owned(),
        })
    }
}

/// Which release activity events to read: newest first, at most `limit`,
/// strictly older than `before` when given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseEventsRequest {
    /// The release id (`r` of `_.releases.<r>`).
    pub release: ReleaseId,
    /// The page size.
    pub limit: NonZeroUsize,
    /// Only events strictly older than this cursor.
    pub before: Option<ReleaseEventsCursor>,
}

/// One page of release activity events, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseEventsPage {
    /// The visible events on this page.
    pub events: Vec<ReleaseActivityEvent>,
    /// Cursor for the next (older) page; `None` on the last page.
    pub next: Option<ReleaseEventsCursor>,
}

/// One release activity event derived from the sequenced log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseActivityEvent {
    /// The transaction's log position.
    pub seq: Seq,
    /// The transaction id.
    pub txn: TransactionId,
    /// When it committed.
    pub committed_at: Timestamp,
    /// Who committed it (`None`: system/import).
    pub author: Option<String>,
    /// Document id key for deterministic keyset ordering (`_.releases.<r>` or
    /// `versions.<r>.<pub>`).
    pub(crate) cursor_doc_id: String,
    /// What happened to the release or one of its version documents.
    pub kind: ReleaseActivityKind,
}

/// What a release activity event records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseActivityKind {
    /// The release document was created.
    CreateRelease,
    /// The release was scheduled for `publish_at`.
    ScheduleRelease {
        /// Scheduled publish timestamp.
        publish_at: Timestamp,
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
    AddDocument {
        /// The published document id.
        document_id: DocumentId,
        /// The document's `_type`.
        document_type: String,
        /// The version document id (`versions.<r>.<document_id>`).
        version_id: DocumentId,
    },
    /// A document version was discarded from the release.
    DiscardDocument {
        /// The published document id.
        document_id: DocumentId,
        /// The document's `_type`.
        document_type: String,
        /// The version document id (`versions.<r>.<document_id>`).
        version_id: DocumentId,
        /// The version's last `_rev` before discard.
        version_revision: Rev,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips_and_rejects_malformed_input() {
        let cursor = ReleaseEventsCursor {
            seq: Seq::from(42),
            doc_id: "versions.r1.doc-a".to_owned(),
        };
        let encoded = cursor.to_string();
        assert_eq!(encoded, "42:versions.r1.doc-a");
        assert_eq!(encoded.parse::<ReleaseEventsCursor>().unwrap(), cursor);
        for bad in ["", "42", "42:", ":versions.r1.a", "abc:versions.r1.a"] {
            assert!(bad.parse::<ReleaseEventsCursor>().is_err(), "{bad}");
        }
    }
}

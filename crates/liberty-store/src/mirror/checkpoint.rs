//! Public data types for mirror state, baseline batches, live operations, and
//! cutover promotion outcomes.

use std::fmt;
use std::str::FromStr;

use liberty_core::{DocumentId, Rev, Timestamp, TransactionId};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::access::timestamp;
use crate::documents::DocumentBody;
use crate::error::StoreError;

/// Lifecycle state of an active mirror replica (`mirror_state.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MirrorStatus {
    /// Importing the opening baseline snapshot while buffering live events.
    Bootstrapping,
    /// Continuously applying live transactions from the source stream.
    Streaming,
    /// Gracefully stopped at a clean transaction boundary; resumable via `Last-Event-ID`.
    Paused,
    /// Stopped fail-closed after a gap, reset, or unrecoverable error; requires `--rebaseline`.
    Failed,
}

impl MirrorStatus {
    /// The lowercase SQL representation stored in `public.mirror_state.state`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bootstrapping => "bootstrapping",
            Self::Streaming => "streaming",
            Self::Paused => "paused",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for MirrorStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MirrorStatus {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "bootstrapping" => Ok(Self::Bootstrapping),
            "streaming" => Ok(Self::Streaming),
            "paused" => Ok(Self::Paused),
            "failed" => Ok(Self::Failed),
            _ => Err("expected bootstrapping, streaming, paused or failed"),
        }
    }
}

/// One row of `public.mirror_state`. Never stores tokens or raw content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorStateRow {
    /// The mirrored target dataset id.
    pub dataset_id: i32,
    /// Sanitized source base URL (origin + optional path, no credentials or query).
    pub source_url: String,
    /// Source dataset name.
    pub source_dataset: String,
    /// Pinned source API version (e.g. `v2025-02-19`).
    pub api_version: String,
    /// Current mirror lifecycle state.
    pub state: MirrorStatus,
    /// Opaque SSE cursor from the last atomically committed transaction group.
    pub last_event_id: Option<String>,
    /// Last source transaction id committed on this replica.
    pub last_transaction_id: Option<String>,
    /// Cumulative documents written across baseline and live updates.
    pub documents_synced: i64,
    /// Cumulative source transactions applied.
    pub transactions_synced: i64,
    /// Cumulative asset binaries verified and stored.
    pub assets_synced: i64,
    /// UTC timestamp of the last synced baseline batch or live transaction.
    pub last_synced_at: Option<Timestamp>,
    /// Safe redacted error category when `state == Failed` (never raw content/secrets).
    pub last_error: Option<String>,
    /// When mirroring was first enabled for this dataset.
    pub created_at: Timestamp,
    /// When the mirror row was last updated.
    pub updated_at: Timestamp,
}

/// Sanitized source metadata written when starting or rebaselining a mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorConfigRow {
    /// Sanitized source base URL (no credentials or query).
    pub source_url: String,
    /// Source dataset name.
    pub source_dataset: String,
    /// Pinned API version string.
    pub api_version: String,
}

/// One validated baseline document to store verbatim with its source revision.
#[derive(Debug, Clone)]
pub struct MirrorBaselineDoc {
    /// Exact document `_id` (including `drafts.*`, `versions.*`, system docs).
    pub id: DocumentId,
    /// Document `_type`.
    pub doc_type: String,
    /// Exact source `_rev`.
    pub rev: Rev,
    /// Source `_createdAt`.
    pub created_at: Timestamp,
    /// Source `_updatedAt`.
    pub updated_at: Timestamp,
    /// Full validated JSON body text.
    pub body: DocumentBody,
}

/// One document change inside a source transaction group.
#[derive(Debug, Clone)]
pub enum MirrorOp {
    /// Create or replace a document (`appear` or `update` transition).
    Upsert {
        /// Document `_id`.
        id: DocumentId,
        /// Document `_type`.
        doc_type: String,
        /// Resulting source `_rev`.
        rev: Rev,
        /// Prior revision (`None` for `appear`, `Some` for `update`).
        previous_rev: Option<Rev>,
        /// Document `_createdAt`.
        created_at: Timestamp,
        /// Document `_updatedAt`.
        updated_at: Timestamp,
        /// Full resulting JSON body text.
        body: DocumentBody,
    },
    /// Delete a document (`disappear` transition).
    Delete {
        /// Document `_id`.
        id: DocumentId,
        /// Prior revision before deletion.
        previous_rev: Rev,
    },
}

impl MirrorOp {
    /// The document id this operation targets.
    pub fn id(&self) -> &DocumentId {
        match self {
            Self::Upsert { id, .. } | Self::Delete { id, .. } => id,
        }
    }
}

/// One complete source transaction group to commit atomically with its cursor.
#[derive(Debug, Clone)]
pub struct MirrorTxnInput {
    /// Source transaction id.
    pub txn_id: TransactionId,
    /// Timestamp recorded on the transaction log.
    pub committed_at: Timestamp,
    /// Opaque SSE `eventId` of the final event in this transaction group.
    pub last_event_id: String,
    /// Document operations belonging to this transaction group.
    pub ops: Vec<MirrorOp>,
    /// Asset binaries synced for documents in this transaction group.
    pub assets_synced_delta: i64,
    /// Whether this transaction is being drained during baseline overlap reconciliation.
    pub allow_baseline_overlap: bool,
}

/// Outcome of applying one source transaction group to a mirrored replica.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorApplyOutcome {
    /// Applied document changes and advanced the checkpoint atomically.
    Applied {
        /// Number of document rows written or deleted.
        documents: u64,
    },
    /// Every document in the transaction group already matched the opening baseline.
    OverlapSkipped,
    /// This source transaction id was already committed on this replica.
    AlreadyApplied,
}

/// Outcome of promoting a mirrored replica to a normal writable dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirrorPromoteOutcome {
    /// The `mirror_state` row was deleted and normal writes are now unlocked.
    Promoted(MirrorStateRow),
    /// The dataset is not currently mirrored.
    NotMirrored,
    /// The mirror is in `failed` or `bootstrapping` state and `force` was not passed.
    FailedRequiresForce(MirrorStateRow),
}

pub(crate) struct RawMirrorRow {
    pub(crate) dataset_id: i32,
    pub(crate) source_url: String,
    pub(crate) source_dataset: String,
    pub(crate) api_version: String,
    pub(crate) state: String,
    pub(crate) last_event_id: Option<String>,
    pub(crate) last_transaction_id: Option<String>,
    pub(crate) documents_synced: i64,
    pub(crate) transactions_synced: i64,
    pub(crate) assets_synced: i64,
    pub(crate) last_synced_at: Option<OffsetDateTime>,
    pub(crate) last_error: Option<String>,
    pub(crate) created_at: OffsetDateTime,
    pub(crate) updated_at: OffsetDateTime,
}

pub(crate) fn decode_row(raw: RawMirrorRow) -> Result<MirrorStateRow, StoreError> {
    let state =
        raw.state
            .parse::<MirrorStatus>()
            .map_err(|reason| StoreError::InvalidStoredValue {
                column: "mirror_state.state",
                value: raw.state,
                reason: reason.to_owned(),
            })?;
    let last_synced_at = raw
        .last_synced_at
        .map(|at| timestamp("mirror_state.last_synced_at", at))
        .transpose()?;
    Ok(MirrorStateRow {
        dataset_id: raw.dataset_id,
        source_url: raw.source_url,
        source_dataset: raw.source_dataset,
        api_version: raw.api_version,
        state,
        last_event_id: raw.last_event_id,
        last_transaction_id: raw.last_transaction_id,
        documents_synced: raw.documents_synced,
        transactions_synced: raw.transactions_synced,
        assets_synced: raw.assets_synced,
        last_synced_at,
        last_error: raw.last_error,
        created_at: timestamp("mirror_state.created_at", raw.created_at)?,
        updated_at: timestamp("mirror_state.updated_at", raw.updated_at)?,
    })
}

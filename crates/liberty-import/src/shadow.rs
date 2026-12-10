//! Offline rehearsal. Read ordered full-dataset events (`events`) between
//! validated snapshots (`snapshot`). Any refusal drops all temporary state.

mod events;
mod group;
mod snapshot;

pub use self::events::{VerifiedTransition, validate_full_dataset_mutation};
pub use self::group::{CompletedTransactionGroup, TransactionGroupAccumulator};

use std::path::Path;

use liberty_core::ImportLimits;
use liberty_store::{ShadowRehearsal, Store, StoreError};

use self::snapshot::{Phase, Snapshot};
use crate::{ArchiveEntry, ArchiveReader, Error};

/// Counts for a rehearsal that exactly matched the final snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShadowReport {
    /// Complete captured transactions.
    pub transactions: u64,
    /// Mutation events, including exact overlaps with the baseline.
    pub events: u64,
    /// Documents in the verified final snapshot.
    pub documents: u64,
}

/// Rehearsal refusals carry positions and safe categories. Raw decoder,
/// archive and database errors can contain private fields or identifiers.
#[derive(Debug, thiserror::Error)]
pub enum ShadowError {
    /// Could not read a bounded document stream.
    #[error("{input}: {reason}")]
    Input {
        /// Which file to check.
        input: &'static str,
        /// Safe reader diagnostic.
        reason: &'static str,
    },
    /// Opening a rehearsal requires an authoritative, nonempty baseline.
    #[error("empty opening snapshot: provide a complete source export")]
    EmptyBaseline,
    /// Missing or invalid document identity.
    #[error("{input} line {line}: {reason}")]
    Document {
        /// Which snapshot to check.
        input: &'static str,
        /// One-based line number.
        line: u64,
        /// Decoder category without the original content.
        reason: &'static str,
    },
    /// An incomplete or inconsistent listener capture.
    #[error("listener capture at event {event}: {reason}")]
    Stream {
        /// Capture record ordinal, zero for the opening handshake.
        event: u64,
        /// Safe refusal detail.
        reason: &'static str,
    },
    /// A final snapshot batch did not agree with the replayed state.
    #[error("expected snapshot through line {line}: missing, different or duplicate document")]
    Mismatch {
        /// Last line of the failing batch.
        line: u64,
    },
    /// The replay contains additional documents.
    #[error("expected snapshot is missing {documents} documents")]
    Unmatched {
        /// Number of unmatched documents.
        documents: u64,
    },
    /// Private PostgreSQL staging failed.
    #[error("snapshot storage: {reason}")]
    Storage {
        /// Safe failure description.
        reason: &'static str,
    },
}

impl From<StoreError> for ShadowError {
    fn from(error: StoreError) -> Self {
        let reason = match error {
            StoreError::InvalidDocument { .. } => {
                "duplicate document id or JSON object key in a snapshot"
            }
            StoreError::TimedOut(_) => "database operation timed out",
            StoreError::Overloaded(_) | StoreError::Unavailable(_) => "database unavailable",
            _ => "database operation failed, check temporary table access and input values",
        };
        Self::Storage { reason }
    }
}

/// Replay a normalized unfiltered listener capture against a nonempty
/// opening snapshot. Only exact agreement with a complete second snapshot
/// yields a report. A successful comparison covers document state only.
pub async fn rehearse_shadow(
    store: &Store,
    baseline: &Path,
    events: &Path,
    expected: &Path,
    limits: ImportLimits,
) -> Result<ShadowReport, ShadowError> {
    let mut state = open(store, Snapshot::Replay(baseline), limits).await?;
    let (transactions, events) = events::replay(&mut state, events, limits).await?;
    let documents = finish(state, Snapshot::Replay(expected), limits).await?;
    Ok(ShadowReport {
        transactions,
        events,
        documents,
    })
}

/// Compare two nonempty raw content NDJSON files by id and full JSONB value,
/// ignoring only the top-level revision minted during native import. Both
/// revisions must be valid. This does not verify assets or snapshot completeness.
pub async fn compare_import(
    store: &Store,
    source: &Path,
    target: &Path,
    limits: ImportLimits,
) -> Result<u64, ShadowError> {
    let state = open(store, Snapshot::Content(source), limits).await?;
    finish(state, Snapshot::Content(target), limits).await
}

async fn open(
    store: &Store,
    source: Snapshot<'_>,
    limits: ImportLimits,
) -> Result<ShadowRehearsal, ShadowError> {
    let mut state = store.shadow_rehearsal().await?;
    if Phase::Opening.read(&mut state, source, limits).await? == 0 {
        return Err(ShadowError::EmptyBaseline);
    }
    Ok(state)
}

async fn finish(
    mut state: ShadowRehearsal,
    expected: Snapshot<'_>,
    limits: ImportLimits,
) -> Result<u64, ShadowError> {
    let documents = Phase::Expected.read(&mut state, expected, limits).await?;
    let unmatched = state.finish().await?;
    if unmatched != 0 {
        return Err(ShadowError::Unmatched {
            documents: unmatched,
        });
    }
    Ok(documents)
}

/// One bounded local input. Both snapshots and events accept document
/// entries only. Never hand a file name or input JSON to a public error.
struct Lines {
    input: &'static str,
    reader: ArchiveReader,
}

impl Lines {
    fn open(input: &'static str, path: &Path, limits: ImportLimits) -> Result<Self, ShadowError> {
        let reader =
            ArchiveReader::open(path, limits).map_err(|error| Self::refusal(input, &error))?;
        Ok(Self { input, reader })
    }

    async fn next(&mut self) -> Result<Option<(u64, String)>, ShadowError> {
        match self.reader.next().await {
            Some(Ok(ArchiveEntry::Document { line, raw, .. })) => Ok(Some((line, raw))),
            Some(Ok(_)) => Err(ShadowError::Input {
                input: self.input,
                reason: "expected only NDJSON documents",
            }),
            Some(Err(error)) => Err(Self::refusal(self.input, &error)),
            None => Ok(None),
        }
    }

    fn refusal(input: &'static str, error: &Error) -> ShadowError {
        let reason = match error {
            Error::Io { .. } => "cannot read file, check the path and permissions",
            Error::DocumentTooLarge { .. } => "line exceeds the configured document size limit",
            Error::GzipRatioExceeded { .. } => "gzip expansion ratio exceeds its limit",
            _ => "invalid input, provide a complete NDJSON file",
        };
        ShadowError::Input { input, reason }
    }
}

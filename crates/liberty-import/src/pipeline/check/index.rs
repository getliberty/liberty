//! Typed source identities retained through the end of one archive scan.
//! Seen IDs stay indexed so a later repeat cannot be counted as a new file
//! or document. Callers budget each distinct key before retaining it.

use std::{collections::HashMap, hash::Hash};

use liberty_core::AssetId;

use super::first_examples;
use crate::{ArchiveEntry, ArchiveReader, Result, Sampled};

/// An archive inventory error during offline checks or rehashing.
#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
    /// Distinct local pointer targets exceeded the index budget.
    #[error(
        "archive check exceeds {limit} distinct local asset IDs at document line {line}. Split the export into smaller archives with their referenced files and check each one"
    )]
    Assets {
        /// Maximum number of distinct IDs.
        limit: u64,
        /// One-based document line.
        line: u64,
    },
    /// The source list had a malformed or non-asset row.
    #[error(
        "invalid asset inventory line {line}. Supply one JSON object with a canonical image or file _id per line"
    )]
    SourceRow {
        /// One-based inventory line.
        line: u64,
    },
    /// Asset inventory must consist only of NDJSON records.
    #[error("unexpected binary or metadata in inventory. Supply NDJSON records only")]
    SourceEntry,
    /// Repeated source IDs cannot count as two assets.
    #[error("duplicate source asset ID at inventory line {line}. Supply one row per asset")]
    DuplicateSource {
        /// One-based inventory line.
        line: u64,
    },
    /// An asset file occurred more than once.
    #[error("duplicate archive file for {id}. Keep one file per asset ID and retry")]
    DuplicateFile {
        /// Asset ID parsed from the archive path.
        id: AssetId,
    },
    /// Import staging requires one metadata entry per key.
    #[error("duplicate assets.json key {key}. Restore a single entry for this asset")]
    DuplicateMetadata {
        /// Validated metadata key.
        key: liberty_store::AssetFieldKey,
    },
    /// The optional source comparison has a bounded index.
    #[error(
        "asset comparison exceeds {limit} distinct asset IDs and metadata keys. Split the inventory and export into matching smaller sets"
    )]
    SourceLimit {
        /// Maximum index entries.
        limit: u64,
    },
    /// Invalid or out-of-scope document supplied as the baseline.
    #[error(
        "invalid document inventory line {line}. Supply _id, _type and _rev for each content document. Exclude system and asset documents"
    )]
    SourceDocument {
        /// One-based inventory line.
        line: u64,
    },
    /// A content document cannot be verified without a type and revision.
    #[error(
        "invalid document identity at archive line {line}. Export content with _id, _type and _rev"
    )]
    ArchiveDocument {
        /// One-based document line.
        line: u64,
    },
    /// One identity may appear only once in the inventory.
    #[error("duplicate document ID at inventory line {line}. Supply one row per content document")]
    DuplicateSourceDocument {
        /// One-based inventory line.
        line: u64,
    },
    /// A second occurrence in the archive cannot count as a match.
    #[error("duplicate document ID at archive line {line}. Export each content document once")]
    DuplicateArchiveDocument {
        /// One-based document line.
        line: u64,
    },
    /// The index exceeded its byte budget.
    #[error(
        "document inventory exceeds {limit} bytes of index entries. Split the inventory and export into matching smaller sets"
    )]
    DocumentLimit {
        /// Maximum bytes charged to this index.
        limit: u64,
    },
    /// The release and variant inventory exceeded the system document cap.
    #[error(
        "archive check exceeds {limit} definitions and unmatched release IDs at document line {line}. Check smaller exports that group each release with its versions"
    )]
    Definitions {
        /// Configured system document cap.
        limit: u32,
        /// One-based document line.
        line: u64,
    },
    /// The offline planner's reference instant was not representable.
    #[error(transparent)]
    Clock(#[from] liberty_core::TimestampOutOfRange),
}

/// A source inventory is NDJSON, even if the checked input is a tarball.
pub(super) async fn rows(
    mut source: ArchiveReader,
    mut visit: impl FnMut(&str, u64) -> Result<()>,
) -> Result<()> {
    while let Some(entry) = source.next().await {
        let ArchiveEntry::Document { line, raw, .. } = entry? else {
            return Err(InventoryError::SourceEntry.into());
        };
        visit(&raw, line)?;
    }
    Ok(())
}

pub(super) enum State<T = ()> {
    Pending(u64, T),
    Seen,
}

pub(super) enum Match<T> {
    Expected(T),
    Unexpected,
    Duplicate,
}

/// Expected O(1) probes. Consume the comparison value on the first match,
/// retaining just the key and state. Only unexpected keys grow the index.
pub(super) fn observe<K: Eq + Hash + Clone, T>(
    index: &mut HashMap<K, State<T>>,
    key: &K,
    reserve: impl FnOnce(usize) -> Result<()>,
) -> Result<Match<T>> {
    if let Some(state) = index.get_mut(key) {
        return Ok(match std::mem::replace(state, State::Seen) {
            State::Seen => Match::Duplicate,
            State::Pending(_, value) => Match::Expected(value),
        });
    }
    reserve(index.len())?;
    index.insert(key.clone(), State::Seen);
    Ok(Match::Unexpected)
}

pub(super) fn pending<K, T>(index: HashMap<K, State<T>>) -> Sampled<K> {
    first_examples(index.into_iter().filter_map(|(key, state)| match state {
        State::Pending(ordinal, _) => Some((key, ordinal)),
        State::Seen => None,
    }))
}

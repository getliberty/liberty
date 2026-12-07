//! Per-member family checkpoints (`checkpoint.sql`) and bounded backward write
//! batches (`family.sql`) over `txn_docs`, for incremental event derivation
//! (`derive`).

use std::collections::HashMap;

use liberty_core::{DocumentId, ReleaseId, Rev, Timestamp, TransactionId};

use super::state::FamilyState;
use crate::error::StoreError;
use crate::log::{Seq, invalid};
use crate::pool::TrackedPool;

/// What a transaction did to one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// It did not exist before.
    Created,
    /// It existed before (at `previous`) and after.
    Updated {
        /// Its `_rev` immediately before this transaction.
        previous: Rev,
    },
    /// It existed before (at `last`) and not after.
    Deleted {
        /// Its last `_rev`: the revision its last edit left.
        last: Rev,
    },
}

impl Change {
    /// The document's `_rev` immediately before this transaction, or `None`
    /// when it was created.
    pub(crate) fn previous(&self) -> Option<&Rev> {
        match self {
            Self::Created => None,
            Self::Updated { previous } => Some(previous),
            Self::Deleted { last } => Some(last),
        }
    }
}

/// One document a sequenced transaction wrote.
#[derive(Debug, Clone)]
pub(crate) struct FamilyWrite {
    /// The transaction's log position.
    pub(crate) seq: Seq,
    /// The transaction.
    pub(crate) txn: TransactionId,
    /// When it committed.
    pub(crate) committed_at: Timestamp,
    /// Who committed it (`None`: an import without an author).
    pub(crate) author: Option<String>,
    /// The document.
    pub(crate) id: DocumentId,
    /// What the transaction did to it.
    pub(crate) change: Change,
}

/// The per-member checkpoint right before `upper_seq` (`seq < upper_seq`): the
/// live [`FamilyState`], the distinct release ids present in the family, and
/// the backward chain decoder.
pub(crate) struct FamilyCheckpoint {
    /// Live state of every member right after all writes with `seq < upper_seq`.
    pub(crate) state: FamilyState,
    /// Distinct release ids of `versions.<r>.<base>` members ever written in this family.
    pub(crate) releases: Vec<ReleaseId>,
    /// Expected `next_prev` per member for decoding writes newest-first
    /// (`""` means the member does not exist after the next write we decode).
    expected_next_prev: HashMap<DocumentId, String>,
}

impl FamilyCheckpoint {
    /// Whether this family has no writes at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.expected_next_prev.is_empty()
    }

    /// Whether `id` has ever been written in this family.
    pub(crate) fn contains(&self, id: &DocumentId) -> bool {
        self.expected_next_prev.contains_key(id)
    }

    /// Decodes one batch of raw writes (newest first) into [`FamilyWrite`]s,
    /// advancing the expected revision chain for each member.
    pub(crate) fn decode_batch(
        &mut self,
        raw: Vec<RawFamilyWrite>,
    ) -> Result<Vec<FamilyWrite>, StoreError> {
        let mut writes = Vec::with_capacity(raw.len());
        for row in raw {
            let next_prev = self.expected_next_prev.get(&row.id).ok_or_else(|| {
                invalid("txn_docs.doc_id", &row.id, "missing from family checkpoint")
            })?;
            let previous = revision(&row.prev_rev)?;
            let change = change(row.txn.as_str(), previous, next_prev)?;
            self.expected_next_prev.insert(row.id.clone(), row.prev_rev);
            writes.push(FamilyWrite {
                seq: row.seq,
                txn: row.txn,
                committed_at: row.committed_at,
                author: row.author,
                id: row.id,
                change,
            });
        }
        Ok(writes)
    }
}

/// One undecoded row returned by `family.sql` (newest first).
pub(crate) struct RawFamilyWrite {
    pub(crate) seq: Seq,
    pub(crate) txn: TransactionId,
    pub(crate) committed_at: Timestamp,
    pub(crate) author: Option<String>,
    pub(crate) id: DocumentId,
    pub(crate) prev_rev: String,
}

/// Loads the per-member checkpoint for family `published` right before
/// `upper_seq` (`seq < upper_seq`) in O(k log W) index-only probes.
pub(crate) async fn load_checkpoint(
    pool: &TrackedPool,
    ds: i32,
    published: &DocumentId,
    upper_seq: i64,
) -> Result<FamilyCheckpoint, StoreError> {
    let rows = sqlx::query_file!(
        "src/history/events/checkpoint.sql",
        ds,
        published.base(),
        upper_seq
    )
    .fetch_all(pool)
    .await?;
    let mut state = FamilyState::default();
    let mut expected_next_prev = HashMap::new();
    let mut releases = Vec::new();
    for row in rows {
        let id: DocumentId = row
            .doc_id
            .parse()
            .map_err(|e| invalid("txn_docs.doc_id", &row.doc_id, e))?;
        if let liberty_core::DocumentVariant::Version(release) = id.variant() {
            releases.push(release.clone());
        }
        let next_prev = resolve_member(
            published,
            &id,
            row.next_prev,
            row.last_txn,
            row.last_deletes,
            &mut state,
        )?;
        expected_next_prev.insert(id, next_prev);
    }
    Ok(FamilyCheckpoint {
        state,
        releases,
        expected_next_prev,
    })
}

/// Decodes the shared `(seq, txn_id, committed_at)` stamp of one `txn_docs` row.
pub(crate) fn decode_txn_stamp(
    seq: i64,
    txn_id: &str,
    committed_at: time::OffsetDateTime,
) -> Result<(Seq, TransactionId, Timestamp), StoreError> {
    Ok((
        Seq::from(u64::try_from(seq).map_err(|e| invalid("txn_docs.seq", seq, e))?),
        txn_id
            .parse()
            .map_err(|e| invalid("txn_docs.txn_id", txn_id, e))?,
        Timestamp::try_from(committed_at)
            .map_err(|e| invalid("txn_docs.committed_at", committed_at, e))?,
    ))
}

/// Fetches at most `limit` writes of family `base` with `seq < upper_seq`,
/// newest first (`seq DESC, doc_id ASC`): O(log W + limit).
pub(crate) async fn fetch_batch(
    pool: &TrackedPool,
    ds: i32,
    base: &str,
    upper_seq: i64,
    limit: i64,
) -> Result<Vec<RawFamilyWrite>, StoreError> {
    let rows = sqlx::query_file!("src/history/events/family.sql", ds, base, upper_seq, limit)
        .fetch_all(pool)
        .await?;
    rows.into_iter()
        .map(|row| {
            let (seq, txn, committed_at) =
                decode_txn_stamp(row.seq, &row.txn_id, row.committed_at)?;
            Ok(RawFamilyWrite {
                seq,
                txn,
                committed_at,
                author: row.author,
                id: row
                    .doc_id
                    .parse()
                    .map_err(|e| invalid("txn_docs.doc_id", &row.doc_id, e))?,
                prev_rev: row.prev_rev,
            })
        })
        .collect()
}

fn resolve_member(
    published: &DocumentId,
    id: &DocumentId,
    next_prev: Option<String>,
    last_txn: Option<String>,
    last_deletes: Option<bool>,
    state: &mut FamilyState,
) -> Result<String, StoreError> {
    match (next_prev, last_txn, last_deletes) {
        (Some(next_prev), _, _) => {
            if let Some(rev) = revision(&next_prev)? {
                state.set_alive(published, id, rev);
            }
            Ok(next_prev)
        }
        (None, Some(_), Some(true)) | (None, None, _) => Ok(String::new()),
        (None, Some(last_txn), Some(false)) => {
            let rev: Rev = last_txn
                .parse()
                .map_err(|e| invalid("txn_docs.txn_id", &last_txn, e))?;
            state.set_alive(published, id, rev);
            Ok(last_txn)
        }
        (None, Some(last_txn), None) => Err(invalid(
            "txn_log",
            &last_txn,
            "no effects for a written document",
        )),
    }
}

/// A stored `prev_rev`: `''` is "did not exist".
fn revision(text: &str) -> Result<Option<Rev>, StoreError> {
    match text {
        "" => Ok(None),
        rev => rev
            .parse()
            .map(Some)
            .map_err(|e| invalid("txn_docs.prev_rev", rev, e)),
    }
}

/// What transaction `txn` did to a document whose `_rev` before it was
/// `previous` (`None`: it did not exist), given `next_prev` (the `_rev` left
/// right after `txn`, or `""` if `txn` deleted it).
fn change(txn: &str, previous: Option<Rev>, next_prev: &str) -> Result<Change, StoreError> {
    let deleted = match next_prev {
        "" => true,
        next if next == txn => false,
        next => {
            return Err(invalid(
                "txn_docs.prev_rev",
                next,
                "breaks the revision chain",
            ));
        }
    };
    match (previous, deleted) {
        (None, false) => Ok(Change::Created),
        (Some(previous), false) => Ok(Change::Updated { previous }),
        (Some(last), true) => Ok(Change::Deleted { last }),
        (None, true) => Err(invalid(
            "txn_log.effects",
            txn,
            "deletes a document that did not exist",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_follows_the_backward_revision_chain() {
        let t0 = || Some("t0".parse().unwrap());
        assert_eq!(change("t1", None, "t1").ok(), Some(Change::Created));
        assert_eq!(
            change("t1", t0(), "t1").ok(),
            Some(Change::Updated {
                previous: "t0".parse().unwrap()
            })
        );
        assert_eq!(
            change("t1", t0(), "").ok(),
            Some(Change::Deleted {
                last: "t0".parse().unwrap()
            })
        );
        assert!(change("t1", t0(), "t9").is_err(), "a broken chain");
        assert!(change("t1", None, "").is_err(), "delete without existence");
    }
}

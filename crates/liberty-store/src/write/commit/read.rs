//! The read step (R) of a commit: whether the transaction id is taken, the
//! stored rows of the documents the request names and, for actions, the id
//! and `_rev` of every member of the families they touch, in one statement
//! (`read.sql`). Rows stay text here; planning parses them.

use std::collections::HashMap;

use futures_util::TryStreamExt as _;
use liberty_core::{DocumentId, Rev, Timestamp};
use liberty_mutate::StoredDocument;
use liberty_value::Value;
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::error::StoreError;
use crate::write::InvalidWrite;
use crate::write::commit::budget::CommitBytes;

/// A stored document as read: its text, not yet parsed.
#[derive(Debug)]
pub(crate) struct StoredRow {
    id: String,
    rev: String,
    updated_at: OffsetDateTime,
    body: String,
}

/// A family member as read: its id and `_rev`, no body.
#[derive(Debug)]
pub(crate) struct Member {
    pub(crate) id: String,
    pub(crate) rev: String,
}

/// What the read step found.
#[derive(Debug)]
pub(crate) struct Read {
    /// The dataset already holds the transaction id (C2).
    pub(crate) txn_exists: bool,
    /// The named documents that exist.
    pub(crate) rows: Vec<StoredRow>,
    /// Every member of the read families (named ones too).
    pub(crate) members: Vec<Member>,
    /// The rows passed the attempt's byte budget: reading stopped there.
    pub(crate) too_large: Option<InvalidWrite>,
}

/// The documents a read step fetches.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReadSet<'a> {
    /// These ids (sorted, distinct), with their bodies: the documents the
    /// request names.
    pub(crate) ids: &'a [String],
    /// The id and `_rev` of every member of the families with these base
    /// ids (sorted, distinct; actions only): published, draft and
    /// versions.
    pub(crate) families: &'a [String],
}

impl<'a> ReadSet<'a> {
    /// Nothing: only the transaction id lookup.
    pub(crate) const NONE: ReadSet<'static> = ReadSet {
        ids: &[],
        families: &[],
    };

    /// The documents `ids`, and no family.
    pub(crate) fn ids(ids: &'a [String]) -> Self {
        Self { ids, families: &[] }
    }
}

impl StoredRow {
    /// Constructs a raw stored row read from `public.documents`.
    pub(crate) fn new(id: String, rev: String, updated_at: OffsetDateTime, body: String) -> Self {
        Self {
            id,
            rev,
            updated_at,
            body,
        }
    }

    /// Bytes of stored text.
    pub(crate) fn len(&self) -> usize {
        self.body.len()
    }
}

impl Read {
    /// Bytes of stored text read: the planning work they cause.
    pub(crate) fn body_bytes(&self) -> usize {
        self.rows.iter().map(|row| row.body.len()).sum()
    }
}

/// Reads `set` of dataset `ds` and, when `txn` is given, whether it holds
/// that transaction, through `executor` (a pool, or a snapshot's
/// connection), charging each row's bytes to `budget` as it arrives. One
/// round trip: an index probe per id, and one `documents_base` range per
/// family.
pub(crate) async fn read<'c>(
    executor: impl PgExecutor<'c>,
    ds: i32,
    txn: Option<&str>,
    set: ReadSet<'_>,
    budget: &mut CommitBytes,
) -> Result<Read, StoreError> {
    let ReadSet { ids, families } = set;
    let mut records =
        sqlx::query_file!("src/write/commit/read.sql", ds, txn, ids, families).fetch(executor);
    let mut read = Read {
        txn_exists: false,
        rows: Vec::with_capacity(ids.len()),
        members: Vec::new(),
        too_large: None,
    };
    while let Some(record) = records.try_next().await? {
        let charged = match (record.part, record.id, record.rev) {
            (0, ..) => {
                read.txn_exists = true;
                continue;
            }
            (1, Some(id), Some(rev)) => {
                let (Some(updated_at), Some(body)) = (record.updated_at, record.body) else {
                    return Err(StoreError::Invariant(
                        "a stored document has a body and a time",
                    ));
                };
                let len = body.len();
                read.rows.push(StoredRow {
                    id,
                    rev,
                    updated_at,
                    body,
                });
                len
            }
            (2, Some(id), Some(rev)) => {
                let len = id.len() + rev.len();
                read.members.push(Member { id, rev });
                len
            }
            _ => return Err(StoreError::Invariant("read.sql returns parts 0, 1 and 2")),
        };
        if let Err(over) = budget.charge(charged) {
            read.too_large = Some(over);
            break;
        }
    }
    Ok(read)
}

/// The rows parsed into the documents planning reads, by id: O(bytes).
pub(crate) fn parse_rows(
    rows: Vec<StoredRow>,
) -> Result<HashMap<DocumentId, StoredDocument>, StoreError> {
    let mut docs = HashMap::with_capacity(rows.len());
    for row in rows {
        let invalid = |reason: String| StoreError::InvalidDocument {
            id: row.id.clone(),
            reason,
        };
        let id: DocumentId = row
            .id
            .parse()
            .map_err(|error| invalid(format!("stored id: {error}")))?;
        let rev: Rev = row
            .rev
            .parse()
            .map_err(|error| invalid(format!("stored _rev: {error}")))?;
        let updated_at = Timestamp::try_from(row.updated_at)
            .map_err(|error| invalid(format!("stored updated_at: {error}")))?;
        let body = Value::from_slice(row.body.as_bytes())
            .map_err(|error| invalid(format!("stored body: {error}")))?;
        docs.insert(
            id,
            StoredDocument {
                rev,
                updated_at,
                body,
            },
        );
    }
    Ok(docs)
}

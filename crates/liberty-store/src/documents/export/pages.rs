//! [`ExportPages`]: keyset-paginated reader over `public.documents`, every
//! page from one [`ExportSnapshot`] opened by the first.
//!
//! Every page is one `LIMIT page_size + 1` statement in the snapshot, the
//! lookahead row deciding [`ExportPages::has_more`] without an empty round
//! trip at exact page boundaries. The snapshot holds one pooled connection
//! from the first page to the last, so a caller admits an export for that
//! long; it ends as soon as the last page is read or any page fails, not
//! when the caller drops the reader.

use std::num::NonZeroUsize;
use std::time::Duration;

use liberty_core::{AclMode, DocumentId, MinDataRate};
use sqlx::Row as _;
use sqlx::postgres::PgRow;

use super::snapshot::{ExportSnapshot, SnapshotBounds};
use crate::Store;
use crate::catalog::DatasetHandle;
use crate::config::StoreOptions;
use crate::documents::{DocumentBody, ReadAccess};
use crate::error::StoreError;
use crate::pool::TrackedPool;

/// What a dataset export reads from `public.documents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    /// Exact `_type` names to include (`None` or empty = all types).
    pub types: Option<Vec<String>>,
    /// Resume strictly after this stored document id (`id COLLATE "C" > after_id`).
    pub after_id: Option<DocumentId>,
    /// Maximum stored rows to read per keyset page.
    pub page_size: NonZeroUsize,
    /// The rate its reader must keep: a page asked for when the snapshot
    /// is older than the bytes read so far allow
    /// ([`MinDataRate::deadline`]) is
    /// [`ExportSnapshotEnd::TooSlow`](crate::ExportSnapshotEnd).
    pub min_rate: MinDataRate,
    /// How long the export's snapshot lives at most (`None`: no limit): a
    /// page asked for later is
    /// [`ExportSnapshotEnd::MaxLifetime`](crate::ExportSnapshotEnd).
    pub max_snapshot: Option<Duration>,
}

/// One stored document yielded by [`ExportPages`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportDocument {
    /// Its stored `_id`.
    pub id: DocumentId,
    /// Its exact stored JSON text (key order preserved, never re-serialized).
    pub body: DocumentBody,
}

/// One keyset page of an export.
#[derive(Debug)]
pub struct ExportPage {
    /// Authorized documents in `COLLATE "C"` `_id` order. May be empty when a
    /// residual read grant rejects every row scanned in this database page;
    /// callers check [`ExportPages::has_more`] to know whether more rows remain.
    pub documents: Vec<ExportDocument>,
    /// Stored-row failure that ended the export after `documents`, if any.
    pub failure: Option<StoreError>,
}

/// The access policy can be consumed only once. An open snapshot holds
/// the decision for all pages. A closed reader cannot reopen on an error.
enum State {
    Pending(Box<dyn FnOnce(AclMode) -> ReadAccess + Send>),
    Open(ExportSnapshot),
    Closed,
}

/// Keyset-paginated export reader over `public.documents`.
pub struct ExportPages {
    pool: TrackedPool,
    options: StoreOptions,
    dataset: DatasetHandle,
    state: State,
    types: Option<Vec<String>>,
    /// Last **scanned** stored id in Postgres (internal only; never emitted as
    /// a client cursor, so ungranted ids are never leaked while still
    /// guaranteeing forward progress across residual-filtered pages).
    scan_after: Option<String>,
    page_size: NonZeroUsize,
    bounds: SnapshotBounds,
}

impl std::fmt::Debug for ExportPages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportPages")
            .field("dataset_id", &self.dataset.id)
            .field("page_size", &self.page_size)
            .field("done", &!self.has_more())
            .field("snapshot_open", &matches!(self.state, State::Open(_)))
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Streams stored documents of `ds` in `COLLATE "C"` `_id` order, filtered
    /// by `request.types` and the read policy (SQL pushdown plus exact
    /// residual GROQ evaluation). The first page opens a snapshot and
    /// passes its dataset ACL mode to `access_for` once for all pages.
    pub fn export_documents(
        &self,
        ds: &DatasetHandle,
        access_for: impl FnOnce(AclMode) -> ReadAccess + Send + 'static,
        request: ExportRequest,
    ) -> ExportPages {
        let types = request.types.filter(|list| !list.is_empty());
        let scan_after = request.after_id.map(|id| id.to_string());
        ExportPages {
            pool: self.pool.clone(),
            options: self.writer.options,
            dataset: ds.clone(),
            state: State::Pending(Box::new(access_for)),
            types,
            scan_after,
            page_size: request.page_size,
            bounds: SnapshotBounds {
                min_rate: request.min_rate,
                max_lifetime: request.max_snapshot,
            },
        }
    }
}

impl ExportPages {
    /// Whether more database rows may remain to be scanned.
    pub fn has_more(&self) -> bool {
        !matches!(self.state, State::Closed)
    }

    /// Reads the next keyset page from the export's snapshot (`None` once
    /// exhausted). An error ends the export and its snapshot. A failed
    /// `COMMIT` after the last page is returned as that page's error: its
    /// rows were consistent, but the caller reports the export as failed
    /// rather than guess (review Q2 M2).
    pub async fn next_page(&mut self) -> Result<Option<ExportPage>, StoreError> {
        let page_size = self.page_size.get();
        // A failed or cancelled page drops the transaction and leaves the
        // reader closed. Only a successful page can hand it back.
        let mut snapshot = match std::mem::replace(&mut self.state, State::Closed) {
            State::Closed => return Ok(None),
            State::Open(snapshot) => snapshot.within_bounds()?,
            State::Pending(access_for) => {
                let limit = i64::try_from(page_size.saturating_add(1)).map_err(|error| {
                    tracing::error!(%error, page_size, "export page size exceeds i64::MAX");
                    StoreError::Invariant("export page size exceeds i64::MAX")
                })?;
                ExportSnapshot::open(
                    &self.pool,
                    &self.options,
                    self.bounds,
                    &self.dataset,
                    self.types.as_deref(),
                    limit,
                    access_for,
                )
                .await?
            }
        };
        if snapshot.access.allows_nothing() {
            snapshot.end(&self.pool).await?;
            return Ok(None);
        }
        let rows = snapshot
            .rows(&self.pool, self.scan_after.as_deref())
            .await?;
        let more = rows.len() > page_size;
        let grant_exact = snapshot.grant_exact();
        let (page, bytes) = self.accept_rows(
            &snapshot.access,
            rows.into_iter().take(page_size),
            grant_exact,
        )?;
        if more && page.failure.is_none() {
            snapshot.read(bytes);
            self.state = State::Open(snapshot);
        } else {
            snapshot.end(&self.pool).await?;
        }
        Ok(Some(page))
    }

    /// The authorized documents of a page's `rows`, and the stored bytes
    /// they hold (all of them, authorized or not: the snapshot read them).
    fn accept_rows(
        &mut self,
        access: &ReadAccess,
        rows: impl ExactSizeIterator<Item = PgRow>,
        grant_exact: bool,
    ) -> Result<(ExportPage, u64), StoreError> {
        let mut page = ExportPage {
            documents: Vec::with_capacity(rows.len()),
            failure: None,
        };
        let mut bytes = 0_u64;
        for row in rows {
            let id_text: String = row.try_get(0)?;
            let body_text: String = row.try_get(1)?;
            self.scan_after = Some(id_text.clone());
            bytes = bytes.saturating_add(body_text.len() as u64);

            match Self::accept_row(access, &id_text, body_text, grant_exact) {
                Ok(Some(doc)) => page.documents.push(doc),
                Ok(None) => {}
                Err(error) => {
                    page.failure = Some(error);
                    break;
                }
            }
        }
        Ok((page, bytes))
    }

    fn accept_row(
        access: &ReadAccess,
        id_text: &str,
        body_text: String,
        grant_exact: bool,
    ) -> Result<Option<ExportDocument>, StoreError> {
        if !grant_exact && !access.allows_json_body(id_text, &body_text)? {
            return Ok(None);
        }
        let id = id_text
            .parse::<DocumentId>()
            .map_err(|error| StoreError::InvalidStoredValue {
                column: "documents.id",
                value: id_text.to_owned(),
                reason: error.to_string(),
            })?;
        let body =
            DocumentBody::from_json(body_text).map_err(|error| StoreError::InvalidStoredValue {
                column: "documents.body",
                value: id.to_string(),
                reason: error.to_string(),
            })?;
        Ok(Some(ExportDocument { id, body }))
    }
}

//! Restoring archived release versions from document history (`lastRevision`;
//! M5 Tasks R2/R3).

use liberty_core::{DocumentId, Rev};
use liberty_value::Value;

use crate::catalog::DatasetHandle;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::history::HistoryPoint;
use crate::store::Store;

/// Loads the pre-archive revision of each document named in a release's
/// `finalDocumentStates` via [`Store::documents_at`] (`HistoryPoint::LastRevision`).
///
/// If the archive transaction (`archive_rev`) has not yet been stamped into
/// `txn_seq`, flushes pending sequencer work for `ds` first so immediate
/// archive → unarchive sequences always find the archived versions in history.
pub(crate) async fn restore_archived_versions(
    store: &Store,
    ds: &DatasetHandle,
    archive_rev: &Rev,
    ids: &[DocumentId],
) -> Result<Vec<Value>, StoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if store.seq_of(ds, archive_rev.transaction()).await?.is_none() {
        store.writer.sequencer.flush(ds.id).await?;
    }
    store
        .documents_at(ds, ReadAccess::All, ids, &HistoryPoint::LastRevision)
        .await
}

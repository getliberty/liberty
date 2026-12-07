//! The history side of [`Store`]: reads over the sequenced log, on the
//! read pool. Every read takes the caller's [`ReadAccess`] and shows
//! nothing it hides (human review: access).

use liberty_core::DocumentId;
use liberty_value::Value;

use super::events::{
    EventsPage, EventsRequest, ReleaseEventsPage, ReleaseEventsRequest, read_events,
    read_release_events,
};
use super::transactions::{TransactionPages, TransactionsRequest, read_transactions};
use super::{HistoryPoint, documents_at};
use crate::catalog::DatasetHandle;
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::store::Store;

impl Store {
    /// The page of `request.id`'s lifecycle events in `ds`, newest first: one statement.
    pub async fn document_events(
        &self,
        ds: &DatasetHandle,
        access: ReadAccess,
        request: &EventsRequest,
    ) -> Result<EventsPage, StoreError> {
        read_events(
            &self.pool,
            ds.id,
            access,
            request,
            self.writer
                .options
                .history
                .max_document_event_scan_rows
                .get(),
        )
        .await
    }

    /// One bounded page of `request.release`'s activity events in `ds`, newest
    /// first (`/data/history/{ds}/events/releases/{id}`).
    pub async fn release_events(
        &self,
        ds: &DatasetHandle,
        access: ReadAccess,
        request: &ReleaseEventsRequest,
    ) -> Result<ReleaseEventsPage, StoreError> {
        read_release_events(
            &self.pool,
            ds.id,
            access,
            request,
            self.writer
                .options
                .history
                .max_release_event_scan_rows
                .get(),
        )
        .await
    }

    /// The sequenced transactions `request` lists in `ds`, page by page; nothing runs until the first page is asked for.
    pub fn history_transactions(
        &self,
        ds: &DatasetHandle,
        access: ReadAccess,
        request: TransactionsRequest,
    ) -> TransactionPages {
        read_transactions(self.pool.clone(), ds.id, access, request)
    }

    /// The documents of `ids` in `ds` as they stood at `point`, in request order; ids that did not exist
    /// then are absent.
    pub async fn documents_at(
        &self,
        ds: &DatasetHandle,
        access: ReadAccess,
        ids: &[DocumentId],
        point: &HistoryPoint,
    ) -> Result<Vec<Value>, StoreError> {
        documents_at::documents_at(&self.pool, ds.id, access, ids, point).await
    }
}

//! The commit's read of the documents a query selection picked, in the
//! selection's own snapshot (W4 brief §1.2; `write::plan::select`).

use super::pg_source::PgSource;
use crate::error::StoreError;
use crate::write::{CommitBytes, Read};

impl PgSource {
    /// The stored rows of `ids` of dataset `ds` in this source's snapshot
    /// (see [`Snapshot::stored`](super::snapshot::Snapshot::stored)).
    pub(crate) fn stored(
        &self,
        ds: i32,
        ids: &[String],
        budget: &mut CommitBytes,
    ) -> Result<Read, StoreError> {
        self.snapshot.stored(ds, ids, budget)
    }
}

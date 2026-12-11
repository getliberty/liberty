//! `dataset.delete`: tombstones a live dataset, its addons and its
//! dataset-scoped GraphQL APIs and webhooks (`ManageCatalog::delete_dataset`,
//! the one delete); the purge (MD4) removes its documents later. A missing
//! dataset of an admitted project is `Removal::AlreadyAbsent`, as Sanity's
//! HTTP route answers it; on the CLI and MCP the confirmation finds no
//! row first and refuses. A name
//! can be reused at once, so on the `liberty` CLI and MCP a confirmation
//! is bound to the dataset's creation instant (`Handler::identity`): a
//! delete and re-create between question and answer is refused as stale.

use liberty_store::{ManageCatalog, StoreError};

use super::{Delete, Removal, impl_dataset_destructive_handler, named, scope_of};
use crate::audit::Change;
use crate::error::Result;
use crate::service::{Applied, Call, Handler as _, ManageTx, target_gone};

impl Delete {
    async fn delete_row(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<Removal>> {
        let scope = scope_of(&self.project, &self.dataset);
        match ManageCatalog::delete_dataset(tx.conn(), call.scope(), &scope).await {
            Ok(()) => Ok(Applied {
                output: Removal::Deleted,
                change: self.plan()?,
            }),
            // The scope admitted the project: only the dataset is missing.
            Err(StoreError::DatasetNotFound(_)) => Ok(Applied {
                output: Removal::AlreadyAbsent,
                change: Change::default(),
            }),
            Err(other) => Err(target_gone(other)),
        }
    }
}

impl_dataset_destructive_handler!(
    Delete,
    Removal,
    |cmd: &Delete| Ok(Change::deleted(named(&cmd.dataset))),
    super::dataset_identity,
    Delete::delete_row
);

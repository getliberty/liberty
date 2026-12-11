//! `dataset.create`: a new dataset in the caller's project, created by the
//! caller (its audit actor id), with its description and embeddings
//! settings in the same transaction. A taken name is
//! `Conflict::DatasetExists`.

use futures_util::future::BoxFuture;
use liberty_store::{ManageCatalog, NewDataset, StoreError};

use super::{Create, Summary, named, scope_of};
use crate::audit::{Change, Subject};
use crate::error::{Conflict, Error, Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, Validate, target_gone};

impl Validate for Create {
    /// The name and visibility are checked when the input is decoded; the
    /// embeddings projection's length here.
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.embeddings.input().map(drop)
    }
}

impl Handler for Create {
    fn subject(&self) -> Subject {
        Subject::Dataset(self.dataset.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(
            named(&self.dataset).with("aclMode", &self.acl_mode.acl_mode()),
        ))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Summary>>> {
        Box::pin(async move {
            let scope = scope_of(&self.project, &self.dataset);
            let new = NewDataset {
                description: self.description.as_deref(),
                embeddings: self.embeddings.input()?,
                ..NewDataset::new(&scope, self.acl_mode.acl_mode(), call.actor_id)
            };
            let created = ManageCatalog::create_dataset(tx.conn(), call.scope(), &new)
                .await
                .map_err(|error| match error {
                    StoreError::DatasetExists(_) => Error::Conflict(Conflict::DatasetExists),
                    other => target_gone(other),
                })?;
            Ok(Applied {
                output: created.into(),
                change: self.plan()?,
            })
        })
    }
}

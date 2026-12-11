//! `dataset.edit`: a live dataset's new visibility, description, or both.
//! Reads check the mode on every request (never cached), so it applies
//! from the next read. The audit row names the dataset and a new mode,
//! never the description (free text).

use futures_util::future::BoxFuture;
use liberty_store::{DatasetChange, ManageCatalog};

use super::{Edit, Edited, named, scope_of};
use crate::audit::{Change, Subject};
use crate::error::{Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, Validate, target_gone};

impl Validate for Edit {
    /// The name and visibility are checked when the input is decoded; an
    /// edit must change something.
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        if self.acl_mode.is_none() && self.description.is_none() {
            return Err(ValidationError::Field {
                field: "acl_mode",
                reason: "name a change: acl_mode, description or both".to_owned(),
            });
        }
        Ok(())
    }
}

impl Handler for Edit {
    fn subject(&self) -> Subject {
        Subject::Dataset(self.dataset.clone())
    }

    fn plan(&self) -> Result<Change> {
        let after = match self.acl_mode {
            Some(mode) => named(&self.dataset).with("aclMode", &mode.acl_mode()),
            None => named(&self.dataset),
        };
        Ok(Change::updated(named(&self.dataset), after))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Edited>>> {
        Box::pin(async move {
            let scope = scope_of(&self.project, &self.dataset);
            let change = DatasetChange {
                acl: self.acl_mode.map(super::Visibility::acl_mode),
                description: self.description.as_ref().map(Option::as_deref),
            };
            let row = ManageCatalog::edit_dataset(tx.conn(), call.scope(), &scope, change)
                .await
                .map_err(target_gone)?;
            Ok(Applied {
                output: row.into(),
                change: self.plan()?,
            })
        })
    }
}

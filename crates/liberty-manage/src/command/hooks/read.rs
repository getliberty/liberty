//! `hook.list` and `hook.get`: reads whose answers open each hook's
//! sealed headers with the call's key provider. A hook of another project,
//! or of a project outside the caller's tenancy, is `Missing::Webhook`
//! either way.

use liberty_store::ManageCatalog;

use super::answer::Hook;
use super::{Get, List};
use crate::audit::Subject;
use crate::error::{Error, Missing, Result};
use crate::service::{Call, ManageTx, ReadCommand};

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Vec<Hook>> {
        let rows = ManageCatalog::webhooks(tx.conn(), call.scope(), &self.project).await?;
        rows.into_iter()
            .map(|row| Hook::of(row, || call.keys()))
            .collect()
    }
}

impl ReadCommand for Get {
    fn reads(&self) -> Subject {
        Subject::Webhook(self.hook.clone())
    }

    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Hook> {
        let row = ManageCatalog::webhook(tx.conn(), call.scope(), &self.project, &self.hook)
            .await?
            .ok_or(Error::NotFound(Missing::Webhook))?;
        Hook::of(row, || call.keys())
    }
}

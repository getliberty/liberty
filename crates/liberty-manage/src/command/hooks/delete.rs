//! `hook.delete`: deletes a hook of the caller's project; it stops firing
//! and loses its sealed secret and headers. On the `liberty` CLI and
//! MCP a confirmation names the hook's id and is bound to its creation
//! instant, read under a row lock (`ManageCatalog::lock_webhook`). Over
//! HTTP the Sanity CLI picks the hook by name and asks the person itself.

use futures_util::future::BoxFuture;
use liberty_store::ManageCatalog;

use super::Delete;
use crate::audit::{Change, Fields, Subject};
use crate::error::{Error, Missing, Result};
use crate::service::{Applied, Call, Handler, ManageTx, RowIdentity, target_gone};

const NO_HOOK: Error = Error::NotFound(Missing::Webhook);

impl Handler for Delete {
    fn subject(&self) -> Subject {
        Subject::Webhook(self.hook.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::deleted(Fields::new().with("id", &self.hook)))
    }

    fn identity<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(async move {
            ManageCatalog::lock_webhook(tx.conn(), call.scope(), &self.project, &self.hook)
                .await
                .map_err(target_gone)?
                .map(RowIdentity::created_at)
                .ok_or(NO_HOOK)
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<()>>> {
        Box::pin(async move {
            let deleted =
                ManageCatalog::delete_webhook(tx.conn(), call.scope(), &self.project, &self.hook)
                    .await
                    .map_err(target_gone)?;
            if !deleted {
                return Err(NO_HOOK);
            }
            Ok(Applied {
                output: (),
                change: self.plan()?,
            })
        })
    }
}

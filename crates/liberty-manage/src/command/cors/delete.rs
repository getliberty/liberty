//! `cors.delete`: removes an origin of the caller's project by its id. On
//! the `liberty` CLI and MCP a confirmation names the id and is bound to
//! the origin's never-reused key, read with the project row locked
//! (`ManageCatalog::lock_cors_origin`), so an answer replayed after the
//! delete finds nothing. Over HTTP the Sanity CLI asks the person itself.

use futures_util::future::BoxFuture;
use liberty_store::{ManageCatalog, StoreError};

use super::{Delete, identified};
use crate::audit::{Change, Subject};
use crate::error::{Error, Missing, Result};
use crate::service::{Applied, Call, Handler, ManageTx, RowIdentity, target_gone};

const NO_ORIGIN: Error = Error::NotFound(Missing::CorsOrigin);

/// A store refusal of an origin that is not there as [`NO_ORIGIN`].
fn origin_gone(error: StoreError) -> Error {
    match error {
        StoreError::CorsOriginNotFound => NO_ORIGIN,
        other => target_gone(other),
    }
}

impl Handler for Delete {
    fn subject(&self) -> Subject {
        Subject::CorsOrigin(self.id)
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::deleted(identified(self.id)))
    }

    fn identity<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(async move {
            ManageCatalog::lock_cors_origin(tx.conn(), call.scope(), &self.project, self.id)
                .await
                .map_err(target_gone)?
                .map(RowIdentity::key)
                .ok_or(NO_ORIGIN)
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<()>>> {
        Box::pin(async move {
            ManageCatalog::delete_cors_origin(tx.conn(), call.scope(), &self.project, self.id)
                .await
                .map_err(origin_gone)?;
            Ok(Applied {
                output: (),
                change: self.plan()?,
            })
        })
    }
}

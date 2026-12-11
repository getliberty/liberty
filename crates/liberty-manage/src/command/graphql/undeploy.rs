//! `graphql.undeploy`: removes the API deployed at a live dataset and tag
//! of the caller's project. None there is `Missing::GraphqlApi` (Sanity's
//! 404). A dataset and tag can be deployed again at once, so on the
//! `liberty` CLI and MCP a confirmation is bound to the API's first
//! deploy instant (`Handler::identity`, read with the row locked): an
//! undeploy and redeploy between question and answer is refused as stale.
//! A front end that caches compiled schemas drops its entry only after the
//! call answers, that is after the commit.

use futures_util::future::BoxFuture;
use liberty_store::{ManageCatalog, StoreError};

use super::{Undeploy, located, scope_of};
use crate::audit::{Change, Subject};
use crate::error::{Error, Missing, Result};
use crate::service::{Applied, Call, Handler, ManageTx, RowIdentity, target_gone};

const NO_API: Error = Error::NotFound(Missing::GraphqlApi);

impl Handler for Undeploy {
    fn subject(&self) -> Subject {
        Subject::Graphql(self.tag.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::deleted(located(&self.dataset, &self.tag)))
    }

    fn identity<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(async move {
            let scope = scope_of(&self.project, &self.dataset);
            ManageCatalog::lock_graphql_api(tx.conn(), call.scope(), &scope, &self.tag)
                .await
                .map_err(target_gone)?
                .map(RowIdentity::created_at)
                .ok_or(NO_API)
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<()>>> {
        Box::pin(async move {
            let scope = scope_of(&self.project, &self.dataset);
            ManageCatalog::undeploy_graphql_api(tx.conn(), call.scope(), &scope, &self.tag)
                .await
                .map_err(|error| match error {
                    StoreError::GraphqlApiNotFound => NO_API,
                    other => target_gone(other),
                })?;
            Ok(Applied {
                output: (),
                change: self.plan()?,
            })
        })
    }
}

//! `graphql.deploy`: stores a valid specification at a live dataset and
//! tag of the caller's project, replacing any deployed there, in the
//! call's transaction. An invalid specification is refused before any
//! store call; a dataset that is missing (or deleted while the call runs:
//! the store reads it `FOR SHARE`) is the dataset target's `NotFound`. A
//! front end that caches compiled schemas updates its cache only after the
//! call answers, that is after the commit.

use futures_util::future::BoxFuture;
use liberty_graphql::ApiSpec;
use liberty_store::ManageCatalog;

use super::{Api, Deploy, located, scope_of};
use crate::audit::{Change, Subject};
use crate::error::{Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, Validate, target_gone};

impl Validate for Deploy {
    /// The specification was built when the input was made; one that
    /// cannot be served is refused.
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.schema
            .schema()
            .map(drop)
            .map_err(|error| ValidationError::Field {
                field: "schema",
                reason: error.to_string(),
            })
    }
}

impl Handler for Deploy {
    fn subject(&self) -> Subject {
        Subject::Graphql(self.tag.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(
            located(&self.dataset, &self.tag).with("playgroundEnabled", &self.enable_playground),
        ))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Api>>> {
        Box::pin(async move {
            let scope = scope_of(&self.project, &self.dataset);
            let row = ManageCatalog::deploy_graphql_api(
                tx.conn(),
                call.scope(),
                &scope,
                &self.tag,
                ApiSpec::GENERATION,
                self.enable_playground,
                self.schema.raw(),
            )
            .await
            .map_err(target_gone)?;
            Ok(Applied {
                output: Api::try_from(row)?,
                change: self.plan()?,
            })
        })
    }
}

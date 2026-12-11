//! [`Job`]: one batch of a job the service runs as the instance itself,
//! not for a caller (`liberty serve`'s workers: `key.rewrap`,
//! `audit.prune`; every front end's start-up key registration). A batch
//! runs in its own transaction under the instance's scope; when it changed
//! something, its audit row (actor kind `system`, the job's actor id,
//! front end `worker`) commits with it.
//! Human review: audit.

use liberty_store::{ManageCatalog, ScopeGrants, ScopeIssuer, TenantScope};

use crate::audit::{self, Change, Subject};
use crate::catalog::CommandName;
use crate::error::Result;
use crate::secrets::KeyProvider;
use crate::service::{ManageTx, Service};

/// One batch of job `actor`, begun by [`Service::begin_job`].
pub(crate) struct Job<'s> {
    issuer: &'s ScopeIssuer,
    /// The job's audit actor id.
    actor: &'static str,
    /// The instance's scope: every store statement of the batch takes it.
    pub(crate) scope: TenantScope,
    /// The batch's transaction.
    pub(crate) tx: ManageTx,
}

impl Service {
    /// Begins a batch of job `actor` in its own transaction.
    pub(crate) async fn begin_job(&self, actor: &'static str) -> Result<Job<'_>> {
        let (catalog, issuer, _) = self.job_parts();
        let scope = ManageCatalog::instance_scope(issuer, &ScopeGrants::instance());
        let tx = ManageTx::begin(catalog).await?;
        Ok(Job {
            issuer,
            actor,
            scope,
            tx,
        })
    }

    /// The key provider a job seals and opens with;
    /// `Error::KeysUnavailable` without a key file.
    pub(crate) fn job_keys(&self) -> Result<&dyn KeyProvider> {
        self.job_parts().2.keys()
    }
}

impl Job<'_> {
    /// Commits the batch, with the audit row of `audited` (the command it
    /// ran, on which subject, with which change) when it changed something.
    pub(crate) async fn commit(
        mut self,
        audited: Option<(CommandName, &Subject, &Change)>,
    ) -> Result<()> {
        if let Some((command, subject, change)) = audited {
            let job = (self.actor, command);
            audit::record_job(self.issuer, self.tx.conn(), job, subject, change).await?;
        }
        self.tx.commit().await
    }
}

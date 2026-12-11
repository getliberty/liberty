//! `audit.prune`: delete audit rows older than a retention, never one
//! younger than `ManagementLimits::MIN_AUDIT_RETENTION_DAYS`. One call
//! deletes at most `ManagementLimits::AUDIT_PRUNE_BATCH` of the oldest rows,
//! in its own transaction with its own audit row (the prune itself is
//! audited), and answers whether more may remain: the `liberty audit
//! prune` loop calls it until none do, so row locks stay bounded. The
//! cutoff is the UTC midnight the retention names, so every call of one
//! day prunes to the same instant, and the confirmation is bound to it. A
//! dry run reports how many rows the whole prune would delete.
//! CLI only: a stolen token cannot erase the audit trail.
//!
//! One implementation, two drivers (as `key.rewrap`): `liberty audit
//! prune` runs it through the pipeline as the local operator, and
//! `liberty serve`'s daily worker (`LIBERTY_AUDIT_RETENTION_DAYS`)
//! through [`Service::prune_audit_batch`] as the instance itself, audited
//! with actor kind `system` (actor id `audit-prune`, front end `worker`).
//! Human review: data deletion, audit.

use futures_util::future::BoxFuture;
use liberty_core::ManagementLimits;
use liberty_store::{AuditCutoff, ManageCatalog, TenantScope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use crate::audit::{Change, Fields, Subject};
use crate::catalog::{Command as _, TargetLevel};
use crate::error::{Error, Missing, Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, RowIdentity, Service, Validate};

/// The audit actor id of `liberty serve`'s prune worker.
const JOB: &str = "audit-prune";

/// `audit.prune`: delete one batch of audit rows older than
/// `retention_days` days (counted back from today, UTC).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuditPrune {
    /// Days of audit rows to keep; at least
    /// `ManagementLimits::MIN_AUDIT_RETENTION_DAYS` (90).
    pub retention_days: u16,
}

/// One prune call's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Pruned {
    /// The cutoff: rows older than this instant (RFC 3339, UTC) go.
    pub before: String,
    /// Rows this call deleted.
    pub pruned: u64,
    /// Whether rows older than the cutoff may remain (a full batch).
    pub more: bool,
}

/// The cutoff's audit fields: the instant and how many rows it covers.
fn pruned(cutoff: &AuditCutoff, rows: u64) -> Fields {
    Fields::new()
        .with("before", &cutoff.before)
        .with("auditEvents", &rows)
}

impl AuditPrune {
    /// The cutoff of this retention, read in the call's transaction.
    async fn cutoff(&self, conn: &mut PgConnection, scope: &TenantScope) -> Result<AuditCutoff> {
        ManageCatalog::audit_cutoff(conn, scope, self.retention_days)
            .await?
            // Only an instance scope has a cutoff; the row requires one.
            .ok_or(Error::NotFound(Missing::Target(TargetLevel::Instance)))
    }

    /// Deletes one batch of rows older than this retention's cutoff.
    async fn batch(&self, conn: &mut PgConnection, scope: &TenantScope) -> Result<Applied<Pruned>> {
        let cutoff = self.cutoff(conn, scope).await?;
        let batch = ManagementLimits::AUDIT_PRUNE_BATCH;
        let rows = ManageCatalog::prune_audit_batch(conn, scope, &cutoff, batch).await?;
        Ok(Applied {
            output: Pruned {
                before: cutoff.before.event_text(),
                pruned: rows,
                more: rows >= u64::from(batch.get()),
            },
            change: Change::deleted(pruned(&cutoff, rows)),
        })
    }
}

impl Service {
    /// One `audit.prune` batch run by the instance itself (`liberty
    /// serve`'s worker), in its own transaction, audited with actor kind
    /// `system` when it deleted rows. A retention below the floor is
    /// refused as the command refuses it.
    pub async fn prune_audit_batch(&self, prune: AuditPrune) -> Result<Pruned> {
        prune.validate()?;
        let mut job = self.begin_job(JOB).await?;
        let done = prune.batch(job.tx.conn(), &job.scope).await?;
        let subject = prune.subject();
        let audited =
            (done.output.pruned > 0).then_some((AuditPrune::ENTRY.name(), &subject, &done.change));
        job.commit(audited).await?;
        Ok(done.output)
    }
}

impl crate::service::Validate for AuditPrune {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        if self.retention_days < ManagementLimits::MIN_AUDIT_RETENTION_DAYS {
            return Err(ValidationError::Field {
                field: "retentionDays",
                reason: format!(
                    "must be at least {} days: recent activity is never pruned",
                    ManagementLimits::MIN_AUDIT_RETENTION_DAYS
                ),
            });
        }
        Ok(())
    }
}

impl Handler for AuditPrune {
    fn subject(&self) -> Subject {
        Subject::Instance
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::deleted(
            Fields::new().with("retentionDays", &u32::from(self.retention_days)),
        ))
    }

    fn preview<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Change>> {
        Box::pin(async move {
            let cutoff = self.cutoff(tx.conn(), call.scope()).await?;
            let rows = ManageCatalog::audit_prunable(tx.conn(), call.scope(), &cutoff).await?;
            Ok(Change::deleted(pruned(&cutoff, rows)))
        })
    }

    fn identity<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(async move {
            let cutoff = self.cutoff(tx.conn(), call.scope()).await?;
            Ok(RowIdentity::created_at(cutoff.unix_micros))
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Pruned>>> {
        Box::pin(async move { self.batch(tx.conn(), call.scope()).await })
    }
}

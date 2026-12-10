//! Writing an [`AuditEvent`]: mapped into the store's plain
//! [`AuditRecord`] and appended with `ManageCatalog::record_audit` on the
//! call's own connection, so the row commits or rolls back with the
//! change. The store owns the table and its column names; this file is the
//! one mapping from the sealed event, and from a background job's change
//! ([`record_job`]).

use liberty_store::{
    AuditActorKind, AuditFrontEnd, AuditRecord, AuditRowOutcome, ManageCatalog, ScopeIssuer,
};
use sqlx::PgConnection;

use crate::audit::event::{AuditEvent, AuditOutcome};
use crate::audit::redact::Change;
use crate::audit::subject::Subject;
use crate::catalog::CommandName;
use crate::error::{Error, Result};

/// Appends `event` on `conn`.
pub(crate) async fn record(
    issuer: &ScopeIssuer,
    conn: &mut PgConnection,
    event: &AuditEvent,
) -> Result<()> {
    let change = event
        .change()
        .map(serde_json::value::to_raw_value)
        .transpose()
        .map_err(|source| Error::AuditChange {
            command: event.command(),
            source,
        })?;
    let request_id = event.request_id().to_string();
    let target = event.target().to_string();
    let row = AuditRecord {
        actor_kind: event.actor_kind(),
        actor_id: event.actor_id(),
        front_end: event.front_end().audit_front_end(),
        request_id: Some(&request_id),
        organization: event.organization(),
        project: event.project(),
        command: event.command().as_str(),
        target: &target,
        outcome: match event.outcome() {
            AuditOutcome::Applied => AuditRowOutcome::Applied,
            AuditOutcome::Denied => AuditRowOutcome::Denied,
        },
        change: change.as_deref(),
    };
    ManageCatalog::record_audit(issuer, conn, &row).await?;
    Ok(())
}

/// Appends the applied `change` of background job `job` (its actor id,
/// with actor kind `system` and front end `worker`), which ran `command` on
/// instance-level `subject`, on `conn`: the job's own transaction.
pub(crate) async fn record_job(
    issuer: &ScopeIssuer,
    conn: &mut PgConnection,
    (job, command): (&str, CommandName),
    subject: &Subject,
    change: &Change,
) -> Result<()> {
    let change = serde_json::value::to_raw_value(change)
        .map_err(|source| Error::AuditChange { command, source })?;
    let target = subject.to_string();
    let row = AuditRecord {
        actor_kind: AuditActorKind::System,
        actor_id: job,
        front_end: AuditFrontEnd::Worker,
        request_id: None,
        organization: None,
        project: None,
        command: command.as_str(),
        target: &target,
        outcome: AuditRowOutcome::Applied,
        change: Some(&change),
    };
    ManageCatalog::record_audit(issuer, conn, &row).await?;
    Ok(())
}

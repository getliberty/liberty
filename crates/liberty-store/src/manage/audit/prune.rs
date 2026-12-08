//! Retention pruning of the audit log (`audit.prune`): the cutoff a
//! retention names, how many rows are older, and one bounded batch of them
//! deleted through `liberty_sql.prune_audit_events(before, batch)`
//! (migration `0115_audit_prune_batches.sql`, the one sanctioned delete).
//! Each batch is its caller's own transaction, so the row locks of a prune
//! are bounded by its batch size. Every statement takes
//! `scope.is_instance()` as `$1`: a tenant scope sees and prunes nothing.
//! Human review required: data deletion.

use std::num::NonZeroU32;

use liberty_core::Timestamp;
use sqlx::PgConnection;

use crate::access::timestamp;
use crate::{ManageCatalog, StoreError, TenantScope};

/// The cutoff of a retention: every audit row older than it may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditCutoff {
    /// The start (UTC midnight) of the day `retention_days` before the
    /// transaction's start, so every call of one day prunes to one cutoff.
    pub before: Timestamp,
    /// The same instant in Unix microseconds: the identity a prune's
    /// confirmation is bound to.
    pub unix_micros: i64,
}

impl ManageCatalog {
    /// The cutoff of keeping `retention_days` days of audit rows; `None`
    /// for a tenant scope.
    pub async fn audit_cutoff(
        conn: &mut PgConnection,
        scope: &TenantScope,
        retention_days: u16,
    ) -> Result<Option<AuditCutoff>, StoreError> {
        let row = sqlx::query!(
            r#"SELECT cutoff AS "cutoff!",
                      (EXTRACT(EPOCH FROM cutoff) * 1000000)::bigint AS "micros!"
               FROM (SELECT date_trunc('day', now() AT TIME ZONE 'UTC'
                              - make_interval(days => $2::integer)) AT TIME ZONE 'UTC' AS cutoff
                     WHERE $1::boolean) c"#,
            scope.is_instance(),
            i32::from(retention_days),
        )
        .fetch_optional(conn)
        .await?;
        row.map(|row| {
            Ok(AuditCutoff {
                before: timestamp("audit cutoff", row.cutoff)?,
                unix_micros: row.micros,
            })
        })
        .transpose()
    }

    /// How many audit rows are older than `cutoff` (index `audit_events_at`,
    /// O(rows counted)); 0 for a tenant scope.
    pub async fn audit_prunable(
        conn: &mut PgConnection,
        scope: &TenantScope,
        cutoff: &AuditCutoff,
    ) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM public.audit_events
               WHERE $1::boolean AND at < $2"#,
            scope.is_instance(),
            cutoff.before.to_offset_date_time(),
        )
        .fetch_one(conn)
        .await?;
        counted("count(audit_events)", count)
    }

    /// Deletes at most `batch` of the oldest audit rows older than
    /// `cutoff`, in the caller's transaction; answers how many. A tenant
    /// scope deletes nothing.
    pub async fn prune_audit_batch(
        conn: &mut PgConnection,
        scope: &TenantScope,
        cutoff: &AuditCutoff,
        batch: NonZeroU32,
    ) -> Result<u64, StoreError> {
        let batch = i32::try_from(batch.get()).map_err(|error| StoreError::InvalidStoredValue {
            column: "audit prune batch",
            value: batch.to_string(),
            reason: error.to_string(),
        })?;
        let pruned = sqlx::query_scalar!(
            r#"SELECT liberty_sql.prune_audit_events($2, $3) AS "pruned!"
               WHERE $1::boolean"#,
            scope.is_instance(),
            cutoff.before.to_offset_date_time(),
            batch,
        )
        .fetch_optional(conn)
        .await?;
        pruned.map_or(Ok(0), |pruned| counted("pruned audit_events", pruned))
    }
}

fn counted(column: &'static str, count: i64) -> Result<u64, StoreError> {
    u64::try_from(count).map_err(|error| StoreError::InvalidStoredValue {
        column,
        value: count.to_string(),
        reason: error.to_string(),
    })
}

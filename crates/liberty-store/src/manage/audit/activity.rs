//! An instance administrator's activity feed. Never fetch the subject,
//! actor ID, request ID, tenant IDs or change. Human review required.

use std::num::NonZeroU8;

use liberty_core::{AuditEventId, Timestamp};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{AuditActorKind, AuditFrontEnd, AuditRowOutcome};
use crate::access::timestamp;
use crate::{ManageCatalog, StoreError, TenantScope};

/// The only columns available to the administration activity reader.
#[derive(Debug)]
pub struct AuditActivity {
    /// Database-assigned page cursor.
    pub event_id: AuditEventId,
    /// Time recorded by the audit transaction.
    pub at: Timestamp,
    /// Category of the caller.
    pub actor_kind: AuditActorKind,
    /// Which transport received the call.
    pub front_end: AuditFrontEnd,
    /// Present only if recognized by the current command catalog.
    pub command: Option<String>,
    /// Recorded decision.
    pub outcome: AuditRowOutcome,
}

impl ManageCatalog {
    /// Latest visible UUIDs first, excluding the previous page's last ID.
    /// The maximum UUID is strictly above every generated v7. A backward
    /// primary key seek takes O(log n + limit) with a fixed command catalog.
    /// Each request has its own snapshot. Allocation order need not match
    /// commit order. A non-instance scope sees no rows, even for its projects.
    pub async fn audit_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        after: Option<AuditEventId>,
        limit: NonZeroU8,
        commands: &[&str],
    ) -> Result<Vec<AuditActivity>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT event_id, at, actor_kind AS "actor_kind: AuditActorKind",
                      front_end AS "front_end: AuditFrontEnd", outcome AS "outcome: AuditRowOutcome",
                      CASE WHEN command = ANY($4::text[]) THEN command END AS "command?"
               FROM public.audit_events
               WHERE $1::boolean AND event_id < $2
               ORDER BY event_id DESC LIMIT $3"#,
            scope.is_instance(),
            after.map_or_else(Uuid::max, Uuid::from),
            i64::from(limit.get()),
            commands as &[&str],
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(AuditActivity {
                    event_id: row.event_id.into(),
                    at: timestamp("audit_events.at", row.at)?,
                    actor_kind: row.actor_kind,
                    front_end: row.front_end,
                    command: row.command,
                    outcome: row.outcome,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    // All reads in this instance-only file require the exact SQL predicate
    // and scope-derived first argument. Tenant statements have a separate rule.
    fn guarded(call: &str) -> bool {
        let Some((sql, args)) = call.split_once("\"#,") else {
            return false;
        };
        let sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        let Some((_, tail)) = sql.split_once(" FROM ") else {
            return false;
        };
        tail == "public.audit_events WHERE $1::boolean AND event_id < $2 ORDER BY event_id DESC LIMIT $3"
            && args.trim_start().starts_with("scope.is_instance(),")
    }

    #[test]
    fn every_activity_read_requires_instance_standing() {
        let source = include_str!("activity.rs")
            .split_once("\n#[cfg(test)]")
            .unwrap()
            .0;
        let calls: Vec<_> = source.split("sqlx::query").skip(1).collect();
        assert_eq!(calls.len(), 1, "review each new activity query");
        for call in calls {
            assert!(guarded(call), "{call}");
            for (guard, bypass) in [
                ("$1::boolean AND ", ""),
                (" AND event_id", " OR event_id"),
                ("scope.is_instance(),", "true,"),
                ("scope.is_instance(),", "scope.is_instance() || true,"),
            ] {
                assert!(!guarded(&call.replace(guard, bypass)));
            }
        }
    }
}

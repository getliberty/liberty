//! Management activity for instance administrators. The store filters
//! command names against this binary's catalog before returning rows.
//! Human review required for authorization and audit privacy.

use std::{num::NonZeroU8, sync::LazyLock};

use liberty_core::AuditEventId;
use liberty_store::{AuditActivity, AuditActorKind, AuditFrontEnd, AuditRowOutcome, ManageCatalog};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service::{Call, ManageTx, ReadCommand, page_limit};

/// Management activity in descending event ID order. Refresh the first
/// page for recent activity. Concurrent transactions can commit out of order.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditList {
    /// Resume after the last event ID returned, until the page is empty.
    #[schemars(with = "Option<String>", extend("format" = "uuid"))]
    pub after: Option<AuditEventId>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<NonZeroU8>,
}

/// A decision without actor identity, subject, tenant or change details.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuditSummary {
    /// Database-assigned page cursor.
    #[schemars(with = "String", extend("format" = "uuid"))]
    pub event_id: AuditEventId,
    /// Audit transaction timestamp in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub at: String,
    /// Caller category.
    #[schemars(with = "String", extend("enum" = [AuditActorKind::User, AuditActorKind::Robot, AuditActorKind::LocalOperator, AuditActorKind::System]))]
    pub actor_kind: AuditActorKind,
    /// Transport on which the operation arrived.
    #[schemars(with = "String", extend("enum" = [AuditFrontEnd::Http, AuditFrontEnd::Cli, AuditFrontEnd::Mcp, AuditFrontEnd::Worker]))]
    pub front_end: AuditFrontEnd,
    /// Catalog command, or null when no longer recognized.
    pub command: Option<String>,
    /// Recorded decision.
    #[schemars(with = "String", extend("enum" = [AuditRowOutcome::Applied, AuditRowOutcome::Denied, AuditRowOutcome::Failed]))]
    pub outcome: AuditRowOutcome,
}

impl From<AuditActivity> for AuditSummary {
    fn from(row: AuditActivity) -> Self {
        Self {
            event_id: row.event_id,
            at: row.at.event_text(),
            actor_kind: row.actor_kind,
            front_end: row.front_end,
            command: row.command,
            outcome: row.outcome,
        }
    }
}

impl ReadCommand for AuditList {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        static COMMANDS: LazyLock<Vec<&str>> = LazyLock::new(|| {
            crate::catalog()
                .iter()
                .map(|row| row.name().as_str())
                .collect()
        });
        let rows = ManageCatalog::audit_page(
            tx.conn(),
            call.scope(),
            self.after,
            page_limit(self.limit),
            &COMMANDS,
        )
        .await?;
        Ok(rows.into_iter().map(AuditSummary::from).collect())
    }
}

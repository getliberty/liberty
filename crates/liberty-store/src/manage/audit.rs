//! The management audit log's one write: an [`AuditRecord`] appended to
//! `audit_events` (migration `0020_tenancy.sql`) on the caller's
//! connection, so a change and its audit row commit or roll back together.
//! The table is append-only (its trigger refuses `UPDATE` and `DELETE`);
//! `liberty-manage` maps its sealed audit event into the record, so the
//! store never depends on it. Each column value is spelled once, by its
//! enum's `as_str`, which also serialises it (manage's dry-run plan shows
//! the same names).
//! - `activity`: instance-only metadata pages, with no free-form payloads.
//! - `prune`: retention pruning in bounded batches (`audit.prune`).

mod activity;
mod metrics;
mod prune;

pub use activity::AuditActivity;
pub use metrics::QueueHealthRow;
pub use prune::AuditCutoff;

use liberty_core::{AuditEventId, OrganizationId, ProjectId};
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use sqlx::PgConnection;

use super::scope::{ManageCatalog, ScopeIssuer};
use crate::error::StoreError;

/// Who acted (`audit_events.actor_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum AuditActorKind {
    /// A user.
    User,
    /// A robot (an API token).
    Robot,
    /// The local operator (the `liberty` CLI on the host).
    LocalOperator,
    /// A background job of the instance (the key re-wrap job); its actor
    /// id names the job.
    System,
}

/// Which front end the call came through (`audit_events.front_end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum AuditFrontEnd {
    /// The HTTP management API.
    Http,
    /// The `liberty` CLI.
    Cli,
    /// The MCP server.
    Mcp,
    /// A background worker of `liberty serve`.
    Worker,
}

/// What became of the call (`audit_events.outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum AuditRowOutcome {
    /// The change was made, in this row's transaction.
    Applied,
    /// The call was refused (tenancy or authorization).
    Denied,
    /// The call failed after authorization.
    Failed,
}

/// One audit row as the store writes it: typed ids and enums, plus the
/// redacted change (`liberty-manage` redacts it; the store stores it as
/// sent). `event_id` and `at` are the database's.
#[derive(Debug, Clone, Copy)]
pub struct AuditRecord<'a> {
    /// Who acted.
    pub actor_kind: AuditActorKind,
    /// The user or robot id, or the local operator's operating-system user.
    pub actor_id: &'a str,
    /// The front end.
    pub front_end: AuditFrontEnd,
    /// The request id, when the front end has one.
    pub request_id: Option<&'a str>,
    /// The organization the target sits in.
    pub organization: Option<&'a OrganizationId>,
    /// The project the target sits in.
    pub project: Option<&'a ProjectId>,
    /// The catalog command (`dataset.create`).
    pub command: &'a str,
    /// The target, as the command names it.
    pub target: &'a str,
    /// What became of the call.
    pub outcome: AuditRowOutcome,
    /// The redacted before and after.
    pub change: Option<&'a RawValue>,
}

impl AuditActorKind {
    /// The column value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Robot => "robot",
            Self::LocalOperator => "local_operator",
            Self::System => "system",
        }
    }
}

impl AuditFrontEnd {
    /// The column value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Cli => "cli",
            Self::Mcp => "mcp",
            Self::Worker => "worker",
        }
    }
}

impl AuditRowOutcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Denied => "denied",
            Self::Failed => "failed",
        }
    }
}

impl Serialize for AuditRowOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl Serialize for AuditActorKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl Serialize for AuditFrontEnd {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl ManageCatalog {
    /// Appends `record` on `conn` (the call's transaction, or its own for a
    /// denial) and answers its id. Takes the store's [`ScopeIssuer`]: only
    /// the management service writes the log. Not tenant-scoped: the log
    /// records denials of targets outside the caller's scope too.
    pub async fn record_audit(
        _issuer: &ScopeIssuer,
        conn: &mut PgConnection,
        record: &AuditRecord<'_>,
    ) -> Result<AuditEventId, StoreError> {
        let id = sqlx::query_scalar!(
            "INSERT INTO audit_events (actor_kind, actor_id, front_end, request_id,
                                       organization_id, project_id, command, target,
                                       outcome, change)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::text::json)
             RETURNING event_id",
            record.actor_kind.as_str(),
            record.actor_id,
            record.front_end.as_str(),
            record.request_id,
            record.organization.map(OrganizationId::as_str),
            record.project.map(AsRef::<str>::as_ref),
            record.command,
            record.target,
            record.outcome.as_str(),
            record.change.map(RawValue::get),
        )
        .fetch_one(&mut *conn)
        .await?;
        Ok(AuditEventId::from(id))
    }
}

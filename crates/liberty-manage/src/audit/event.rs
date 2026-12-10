//! One row of the management audit log (`audit_events`, migration
//! `0020_tenancy.sql`; the store draws `event_id` and `at`). Only the
//! pipeline builds one, from the call's context and typed values: its
//! fields are private, and the store reads them through the accessors.

use liberty_core::{OrganizationId, ProjectId};
use liberty_store::AuditActorKind;
use schemars::JsonSchema;
use serde::Serialize;

use crate::audit::redact::Change;
use crate::audit::subject::Subject;
use crate::catalog::CommandName;
use crate::service::{CallContext, Channel, RequestId};
use crate::tenancy::Admitted;

/// What became of an audited call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    /// The change was made, in the transaction that writes this row.
    Applied,
    /// The call was refused: a target outside the caller's tenancy (or
    /// missing), or a missing grant. Committed in the call's own
    /// transaction, which makes no change.
    Denied,
}

/// One audit row (and a dry run's plan). Its JSON Schema types the fields
/// whose text another type spells (the store's actor kind and front end,
/// the request id, the command name, the bare target id) as strings.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct AuditEvent {
    actor: Actor,
    /// The front end the call came through, as the store spells it
    /// (`AuditFrontEnd`).
    #[schemars(with = "String")]
    front_end: Channel,
    /// The call's id (`UUIDv7`).
    #[schemars(with = "String")]
    request_id: RequestId,
    organization: Option<OrganizationId>,
    project: Option<ProjectId>,
    /// The catalog command (`dataset.delete`).
    #[schemars(with = "String")]
    command: CommandName,
    /// The id the command acts on.
    #[schemars(with = "String")]
    target: Subject,
    outcome: AuditOutcome,
    change: Option<Change>,
}

/// Who acted: `{"kind": "robot", "id": "r1"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
struct Actor {
    /// The kind of principal, as the store spells it (`AuditActorKind`).
    #[schemars(with = "String")]
    kind: AuditActorKind,
    id: String,
}

impl AuditEvent {
    pub(crate) fn new(
        ctx: &CallContext,
        command: CommandName,
        place: Option<&Admitted<'_>>,
        target: Subject,
        outcome: AuditOutcome,
        change: Option<Change>,
    ) -> Self {
        let (kind, id) = ctx.actor();
        Self {
            actor: Actor {
                kind,
                id: id.to_owned(),
            },
            front_end: ctx.channel(),
            request_id: ctx.request_id(),
            organization: place.and_then(|at| at.organization).map(|o| o.id.clone()),
            project: place.and_then(|at| at.project).map(|p| p.id.clone()),
            command,
            target,
            outcome,
            change,
        }
    }

    /// An invited account explicitly accepted a grant in the Console. For
    /// registration there is no session-backed caller before this commit.
    pub(crate) fn admin_acceptance(user: &liberty_core::UserId, change: Change) -> Self {
        use crate::Command as _;
        Self {
            actor: Actor {
                kind: AuditActorKind::User,
                id: user.to_string(),
            },
            front_end: Channel::Generated(crate::FrontEnd::Console),
            request_id: RequestId::new(),
            organization: None,
            project: None,
            command: crate::instance::GrantAdmin::ENTRY.name(),
            target: Subject::User(user.clone()),
            outcome: AuditOutcome::Applied,
            change: Some(change),
        }
    }

    /// `actor_kind`: who acted.
    pub const fn actor_kind(&self) -> AuditActorKind {
        self.actor.kind
    }

    /// `actor_id`: the user or robot id, or the local operator's
    /// operating-system user.
    pub fn actor_id(&self) -> &str {
        &self.actor.id
    }

    /// `front_end`: the channel the call came through.
    pub const fn front_end(&self) -> Channel {
        self.front_end
    }

    /// `request_id`: the call's request id.
    pub const fn request_id(&self) -> RequestId {
        self.request_id
    }

    /// `organization_id`: the target's organization, when it exists.
    pub const fn organization(&self) -> Option<&OrganizationId> {
        self.organization.as_ref()
    }

    /// `project_id`: the target's project, when it has one.
    pub const fn project(&self) -> Option<&ProjectId> {
        self.project.as_ref()
    }

    /// `command`: the command's catalog name.
    pub const fn command(&self) -> CommandName {
        self.command
    }

    /// `target`: what the command acts on.
    pub const fn target(&self) -> &Subject {
        &self.target
    }

    /// `outcome`: what became of the call.
    pub const fn outcome(&self) -> AuditOutcome {
        self.outcome
    }

    /// `change`: the auditable fields it changed; `None` for a denial.
    pub const fn change(&self) -> Option<&Change> {
        self.change.as_ref()
    }
}

//! Robot tokens and the roles they take (`token.*`, `role.list`; task MA3):
//! the inputs, outputs and reads here, each change in one file (`create`,
//! `delete`, `rotate`).
//!
//! A robot is created in one project, holding token roles there
//! (`liberty_auth::Role`'s parser: administrator, editor, viewer), never
//! one above its creator's (`policy::RoleCeiling`; a robot creator is
//! already capped by `Role::robot_ceiling`). Its token is generated here,
//! answered once ([`RobotWithToken`]) and stored as its SHA-256 digest
//! only. Audit rows hold the robot's id and roles: never its token, and not
//! its label, which is free text (`audit::redact` admits none). A delete is
//! confirmed on the CLI and MCP against the robot's creation instant. A
//! deleted or rotated token is refused by the management plane at once
//! (it rereads every credential) and by the data plane within the access
//! revalidation bound, open listeners included (both move the robot's
//! projects' access generations; decision 2026-12-18-revocation-gaps; at
//! once on the node that served an HTTP delete or rotate:
//! `Authenticator::forget_robot`).
//!
//! Built-in role discovery is read-only. Listing the labels neither
//! exposes custom grants nor determines which roles a robot may hold.
//! Human review: auth (privilege escalation, token secrecy, revocation).

mod create;
mod delete;
mod rotate;

use std::fmt;
use std::num::NonZeroU8;

use liberty_auth::{RobotToken, Role};
use liberty_core::{ManagementLimits, ProjectId, RobotId, Timestamp};
use liberty_store::{ManageCatalog, ProjectRobot};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};

use crate::audit::Fields;
use crate::policy::ProjectRole;
use crate::service::{Call, ManageTx, ReadCommand, page_limit};

/// `token.list`: the robots of a project in id order, without their tokens.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
    /// Continue after this robot id. Read until the page is short.
    #[serde(default)]
    pub after: Option<RobotId>,
    /// Maximum results per page. Defaults to the largest supported page.
    #[serde(default)]
    pub limit: Option<NonZeroU8>,
}

/// `token.create`: a robot in a project with token roles no higher than
/// the caller's own, and its token, answered once.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The project.
    pub project: ProjectId,
    /// What the token is for (shown as its user's name); surrounding
    /// spaces are dropped.
    #[schemars(length(min = 1, max = ManagementLimits::MAX_ROBOT_LABEL_CHARS))]
    pub label: String,
    /// Its roles on the project: `administrator`, `editor` or `viewer`.
    /// Defaults to `viewer`, as the Sanity CLI's unattended
    /// `tokens create`.
    #[serde(default = "default_roles")]
    pub roles: Vec<String>,
    /// When the token stops working (RFC 3339); never when absent.
    #[serde(default)]
    #[schemars(extend("format" = "date-time"))]
    pub expires_at: Option<String>,
    /// The new robot's id, drawn when the input is decoded, so the audit
    /// row and a dry run name it.
    #[serde(skip, default = "fresh_id")]
    id: RobotId,
}

impl Create {
    /// A robot labelled `label` in `project` holding `roles`, expiring at
    /// `expires_at` (RFC 3339), under a fresh id.
    pub fn new(
        project: ProjectId,
        label: impl Into<String>,
        roles: Vec<String>,
        expires_at: Option<String>,
    ) -> Self {
        Self {
            project,
            label: label.into(),
            roles,
            expires_at,
            id: fresh_id(),
        }
    }

    /// The id the robot is created under.
    pub fn id(&self) -> &RobotId {
        &self.id
    }
}

/// The role a robot gets when none is named: Sanity's CLI default.
fn default_roles() -> Vec<String> {
    vec![Role::Viewer.name().to_owned()]
}

/// A fresh, opaque robot id ([`super::ids::fresh_segment_id`]).
fn fresh_id() -> RobotId {
    super::ids::fresh_segment_id(RobotId::try_new)
}

/// `token.delete`: delete a robot; its token stops working.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    /// The project.
    pub project: ProjectId,
    /// The robot.
    pub robot: RobotId,
}

/// `token.rotate`: replace the calling robot's own token; the old one
/// stops working.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rotate {}

/// List the built-in roles of a project by name. Custom roles are excluded.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoleList {
    /// The project.
    pub project: ProjectId,
}

/// A built-in project role label, without grant rules or membership data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinRole {
    /// Stable role name.
    pub name: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Whether a token may hold it (`token.create`'s roles; Sanity's
    /// `appliesToRobots`). The creator's own role still caps it.
    pub applies_to_robots: bool,
}

/// A robot of a project, without its token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Robot {
    /// Its id.
    pub id: RobotId,
    /// The project that manages it.
    pub project: ProjectId,
    /// Its label.
    pub label: String,
    /// Its role names on the project.
    pub roles: Vec<String>,
    /// When it was created, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// When its token stops working, in UTC; never when absent.
    #[schemars(extend("format" = "date-time"))]
    pub expires_at: Option<String>,
    /// When its token was last used, in UTC (it can lag a use by the
    /// server's `last_used_at` flush period).
    #[schemars(extend("format" = "date-time"))]
    pub last_used_at: Option<String>,
}

impl From<ProjectRobot> for Robot {
    fn from(row: ProjectRobot) -> Self {
        Self {
            id: row.id,
            project: row.project,
            label: row.label,
            roles: row.role_names,
            created_at: row.created_at.event_text(),
            expires_at: row.expires_at.map(Timestamp::event_text),
            last_used_at: row.last_used_at.map(Timestamp::event_text),
        }
    }
}

/// A robot and its token: the one answer that shows the token
/// (`token.create`, `token.rotate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RobotWithToken {
    /// The robot.
    #[serde(flatten)]
    pub robot: Robot,
    /// Its token. Copy it now: only its digest is stored.
    #[schemars(with = "String")]
    pub token: TokenText,
}

/// A token's text in the answer that hands it out: serialized as the text,
/// never printed by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenText(RobotToken);

impl TokenText {
    /// The token's text.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl fmt::Debug for TokenText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for TokenText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.expose())
    }
}

/// The built-in project role a token role name names: every token role
/// is built in (`Role`'s parser accepts only those).
fn project_role(role: Role) -> Option<ProjectRole> {
    liberty_auth::BuiltinRole::named(role.name()).map(ProjectRole::from)
}

/// The audit fields of robot `id` holding `roles`.
fn described(id: &RobotId, roles: &[ProjectRole]) -> Fields {
    Fields::new().with("id", id).with("roles", &roles.to_vec())
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::robot_page(
            tx.conn(),
            call.scope(),
            &self.project,
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        Ok(rows.into_iter().map(Robot::from).collect())
    }
}

impl ReadCommand for RoleList {
    fn read(
        self,
        _: &Call<'_>,
        _: &mut ManageTx,
    ) -> impl Future<Output = crate::Result<Self::Output>> + Send {
        // The pipeline has already admitted this project and checked its
        // roles/read grant. Every project receives the same built-ins.
        // One allocation bounded by the fixed definition table.
        let mut roles: Vec<_> = liberty_auth::BuiltinRole::ALL
            .into_iter()
            .map(|role| BuiltinRole {
                name: role.name(),
                title: role.title(),
                applies_to_robots: role.applies_to_robots(),
            })
            .collect();
        roles.sort_unstable_by_key(|role| role.name);
        std::future::ready(Ok(roles))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_ids_are_valid_and_distinct() {
        let (a, b) = (fresh_id(), fresh_id());
        assert_eq!(a.as_str().len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn a_token_never_prints_but_serializes_in_its_one_answer() {
        let token = TokenText(RobotToken::generate());
        assert_eq!(format!("{token:?}"), "RobotToken(<redacted>)");
        let text = serde_json::to_value(&token).unwrap();
        assert_eq!(text.as_str(), Some(token.expose()));
    }

    #[test]
    fn every_token_role_is_a_builtin_project_role() {
        for role in [Role::Administrator, Role::Editor, Role::Viewer] {
            assert_eq!(project_role(role).map(ProjectRole::name), Some(role.name()));
        }
        assert_eq!(default_roles(), ["viewer"]);
    }
}

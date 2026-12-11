//! Project members (`member.*`; task MU3): direct human memberships. Reads
//! expose only direct assignments. A change (`member.set_role`, the local
//! operator's `member.add`, `member.remove`) runs the steps every
//! membership change shares (`access::roster`) on the project's roster
//! (`roster`): the caller's role ceiling admits both the member's current
//! role and the new one, and the project keeps at least one direct
//! administrator. Approving an access request changes a membership through
//! the same step (`RoleChange`). Robot tokens have their own catalog and
//! are never members here; invitations have theirs (`invites`). The Console shows
//! scoped profiles in the roster. Audit rows hold the user id and role names only.
//! Human review required for tenant scope, membership visibility, the role
//! ceiling, the last administrator and the lock order.

mod roster;

pub use super::roster::Listed;

pub(super) use roster::ProjectRoster;

use std::num::NonZeroU8;

use liberty_auth::RoleName;
use liberty_core::{ProjectId, UserId};
use liberty_store::ManageCatalog;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::command::access::roster::{Absent, ChangingRole, Leaving, RoleCommand};
use crate::service::{Call, ManageTx, ReadCommand, Removing, Shaped, page_limit};

/// `member.list`: direct human memberships, in user ID order.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
    /// Continue after this user ID. Read until the page is empty.
    pub after: Option<UserId>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<NonZeroU8>,
}

/// One assignment, independent of inherited organization permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// The local account.
    pub user_id: UserId,
    /// The stored role, which may be custom.
    pub role_name: String,
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::member_page(
            tx.conn(),
            call.scope(),
            &self.project,
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        Ok(Listed::page::<SetRole>(call, rows))
    }
}

/// `member.set_role`: give a direct member another role. The caller's role
/// ceiling must admit both the member's current role and `role`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetRole {
    /// The project.
    pub project: ProjectId,
    /// The member's account.
    pub user: UserId,
    /// The new role, by its stored name (`role.list`).
    pub role: String,
}

/// `member.add`: the local operator adds an account to a project, or sets
/// the role of one that is a member already (`liberty member add`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Add {
    /// The project.
    pub project: ProjectId,
    /// The account.
    pub user: UserId,
    /// The role, by its stored name.
    pub role: String,
}

/// `member.remove`: remove a direct member from a project. Destructive: on
/// a generated front end it runs only when confirmed against the membership
/// as it is now (a removal and re-add between question and answer is
/// stale).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    /// The project.
    pub project: ProjectId,
    /// The member's account.
    pub user: UserId,
}

impl RoleCommand for SetRole {
    type Roster<'a> = ProjectRoster<'a>;
    const ABSENT: Absent = Absent::Refused;

    fn parts(&self) -> (ProjectRoster<'_>, &UserId, &str) {
        (ProjectRoster(&self.project), &self.user, &self.role)
    }
}

impl RoleCommand for Add {
    type Roster<'a> = ProjectRoster<'a>;
    const ABSENT: Absent = Absent::Joins;

    fn parts(&self) -> (ProjectRoster<'_>, &UserId, &str) {
        (ProjectRoster(&self.project), &self.user, &self.role)
    }
}

impl Leaving for Remove {
    type Role = RoleName;
    type Roster<'a> = ProjectRoster<'a>;

    fn place(&self) -> (ProjectRoster<'_>, &UserId) {
        (ProjectRoster(&self.project), &self.user)
    }
}

impl Shaped for SetRole {
    type Shape = ChangingRole;
}

impl Shaped for Add {
    type Shape = ChangingRole;
}

impl Shaped for Remove {
    type Shape = Removing;
}

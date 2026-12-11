//! Organization members (`org_member.*`): human memberships of an
//! organization and their built-in roles (`OrganizationRole`). A change
//! (`org_member.set_role`, the local operator's `org_member.add`,
//! `org_member.remove`) runs the steps a project member change runs
//! (`access::roster`) on the organization's roster (`roster`): the
//! caller's role ceiling admits the member's current role and the new one,
//! and the organization keeps at least one administrator. Robots are never
//! members here. Audit rows hold the user id and role names only.
//! Human review required for tenant scope, the role ceiling, the last
//! administrator and the lock order.

mod roster;

pub use super::roster::Listed;

use liberty_core::{OrganizationId, UserId};
use liberty_store::ManageCatalog;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU8;

use self::roster::OrganizationRoster;
use crate::command::access::roster::{Absent, ChangingRole, Leaving, RoleCommand};
use crate::policy::OrganizationRole;
use crate::service::{Call, ManageTx, ReadCommand, Removing, Shaped, page_limit};

/// `org_member.list`: an organization's human members, in user ID order.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The organization.
    pub organization: OrganizationId,
    /// Continue after this user ID. Read until the page is empty.
    pub after: Option<UserId>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<NonZeroU8>,
}

/// One member and its organization role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// The local account.
    pub user_id: UserId,
    /// The organization role (`administrator` or `member`).
    pub role_name: String,
}

/// `org_member.set_role`: give a member of the organization another role.
/// The caller's role ceiling must admit both the member's current role and
/// `role`; the organization keeps one administrator.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetRole {
    /// The organization.
    pub organization: OrganizationId,
    /// The member's account.
    pub user: UserId,
    /// The new role: `administrator` or `member`.
    pub role: String,
}

/// `org_member.add`: the local operator adds an account to an organization,
/// or sets the role of one that is a member already (`liberty org add`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Add {
    /// The organization.
    pub organization: OrganizationId,
    /// The account.
    pub user: UserId,
    /// The role: `administrator` or `member`.
    pub role: String,
}

/// `org_member.remove`: remove a member from an organization. Destructive:
/// on a generated front end it runs only when confirmed against the
/// membership as it is now (a removal and re-add between question and
/// answer is stale). Its project memberships stay.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    /// The organization.
    pub organization: OrganizationId,
    /// The member's account.
    pub user: UserId,
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::organization_member_page(
            tx.conn(),
            call.scope(),
            &self.organization,
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        Ok(Listed::page::<SetRole>(call, rows))
    }
}

impl RoleCommand for SetRole {
    type Roster<'a> = OrganizationRoster<'a>;
    const ABSENT: Absent = Absent::Refused;

    fn parts(&self) -> (OrganizationRoster<'_>, &UserId, &str) {
        (
            OrganizationRoster(&self.organization),
            &self.user,
            &self.role,
        )
    }
}

impl RoleCommand for Add {
    type Roster<'a> = OrganizationRoster<'a>;
    const ABSENT: Absent = Absent::Joins;

    fn parts(&self) -> (OrganizationRoster<'_>, &UserId, &str) {
        (
            OrganizationRoster(&self.organization),
            &self.user,
            &self.role,
        )
    }
}

impl Leaving for Remove {
    type Role = OrganizationRole;
    type Roster<'a> = OrganizationRoster<'a>;

    fn place(&self) -> (OrganizationRoster<'_>, &UserId) {
        (OrganizationRoster(&self.organization), &self.user)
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

//! The members of one tenant, at a project (`members`) or an organization
//! (`org_members`), and the steps every membership change shares, written
//! once for both: the role vocabulary ([`TenantRole`]), where the members
//! live ([`Roster`]), the check step ([`may_change`]), a role change
//! (`change`: `set_role`, the local operator's `add`, an approved access
//! request) and a removal (`leave`).
//!
//! The check step bounds every change of a member twice: the caller's role
//! ceiling admits the member's current role (a caller cannot demote,
//! promote or remove someone above it), and no change takes the
//! administrator role from the tenant's last direct human holder. A
//! [`Roster`] locks the member after the pipeline has locked the tenant
//! row, then the holders it counts (tenant, member, holders), so two
//! changes in one tenant serialize and the count sees every change
//! committed before it. Robots never count: they cannot sign in to repair
//! a tenant.
//! Human review: auth (privilege escalation through role changes), the
//! lock order.

mod change;
mod leave;

pub(in crate::command::access) use change::{Absent, ChangingRole, RoleChange, RoleCommand};
pub(in crate::command::access) use leave::Leaving;

use std::future::Future;

use liberty_core::UserId;
use liberty_store::{LockedMember, MemberRow, MemberWrite};
use schemars::JsonSchema;
use serde::Serialize;

use crate::audit::{Auditable, Fields};
use crate::catalog::{Command, FrontEnd};
use crate::error::{Conflict, Error, Result, ValidationError};
use crate::service::{Call, Channel, ManageTx};

/// One human assignment in a project or organization roster. Only the
/// Console displays profiles. Mutation and audit records stay ID-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    /// Local account.
    pub user_id: UserId,
    /// Direct assignment, including custom project roles.
    pub role_name: String,
    /// Display name for the Console roster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Contact address for callers who may manage this roster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl Listed {
    /// Use the corresponding set-role command's grant, never a role name.
    pub(super) fn page<C: Command>(call: &Call<'_>, rows: Vec<MemberRow>) -> Vec<Self> {
        let console = call.context.channel() == Channel::Generated(FrontEnd::Console);
        let manage = console && call.may::<C>();
        rows.into_iter()
            .map(|row| Self {
                user_id: row.user_id,
                role_name: row.role_name,
                name: console.then_some(row.name),
                email: manage.then_some(row.email),
            })
            .collect()
    }
}

/// A role of one kind of tenant, as an input, the store and the role
/// ceiling name it.
pub(crate) trait TenantRole: Auditable + Send + Sync + Sized {
    /// The role an input names, or why it is refused (without echoing it).
    fn requested(role: &str) -> std::result::Result<Self, ValidationError>;

    /// A stored role: the store writes only valid names, so a refusal means
    /// it holds a value it never wrote.
    fn stored(role: &str) -> Result<Self>;

    /// Its stored name.
    fn stored_name(&self) -> &str;

    /// Refuses assigning or taking away the role unless the caller's role
    /// ceiling admits it.
    fn within_ceiling(&self, call: &Call<'_>) -> Result<()>;
}

/// Where one tenant's direct human members live: each statement runs on
/// the call's transaction, scoped to its tenancy.
pub(crate) trait Roster: Send + Sync {
    /// The roles of the tenant.
    type Role: TenantRole;

    /// What a role command answers.
    type Summary: Send;

    /// The role the tenant keeps at least one direct holder of.
    const ADMINISTRATOR: &'static str;

    /// The refusal of a change that would take it from its last holder.
    const LAST: Conflict;

    /// The refusal for a user who is not a member.
    const NO_MEMBER: Error;

    /// The answer of a change that gave `user` `role`.
    fn summary(user: &UserId, role: &Self::Role) -> Self::Summary;

    /// `user`'s membership, locked until the call ends; `None` when the
    /// user is not a member.
    fn lock_member(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        user: &UserId,
    ) -> impl Future<Output = Result<Option<LockedMember>>> + Send;

    /// How many direct members hold [`Self::ADMINISTRATOR`], each locked
    /// until the call ends.
    fn lock_administrators(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> impl Future<Output = Result<u64>> + Send;

    /// The member's role becomes `role`, by its stored name.
    fn set_role(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        user: &UserId,
        role: &str,
    ) -> impl Future<Output = Result<MemberWrite>> + Send;

    /// The account joins with `role`, by its stored name.
    fn add(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        user: &UserId,
        role: &str,
    ) -> impl Future<Output = Result<MemberWrite>> + Send;

    /// The member leaves; whether one did.
    fn remove(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        user: &UserId,
    ) -> impl Future<Output = Result<bool>> + Send;
}

/// The check step of every change of a member, after locking it: the
/// caller's ceiling admits the role it holds (`held`, as stored) and,
/// unless the change keeps that role (`after`; `None`: the member leaves),
/// the tenant keeps an administrator. A dry run runs it too. Answers the
/// held role.
pub(in crate::command::access) async fn may_change<R: Roster>(
    roster: &R,
    call: &Call<'_>,
    tx: &mut ManageTx,
    held: &str,
    after: Option<&R::Role>,
) -> Result<R::Role> {
    let before = R::Role::stored(held)?;
    before.within_ceiling(call)?;
    let keeps_role = after.is_some_and(|after| after.stored_name() == held);
    if held == R::ADMINISTRATOR && !keeps_role && roster.lock_administrators(call, tx).await? <= 1 {
        return Err(Error::Conflict(R::LAST));
    }
    Ok(before)
}

/// A member's audit fields: the user id and, when known, the role.
pub(in crate::command::access) fn member<R: TenantRole>(user: &UserId, role: Option<&R>) -> Fields {
    let fields = Fields::new().with("user", user);
    match role {
        Some(role) => fields.with("role", role),
        None => fields,
    }
}

/// The store statements of a [`Roster`] over a tenant id (`self.0`), by
/// the `ManageCatalog` functions that run them: every roster's statements
/// take the same arguments, so one body serves all of them.
macro_rules! roster_statements {
    ($lock_member:ident, $lock_holders:ident, $set_role:ident, $add:ident, $remove:ident) => {
        roster_statements!(@account lock_member = $lock_member -> Option<::liberty_store::LockedMember>);
        roster_statements!(@account remove = $remove -> bool);
        roster_statements!(@role set_role = $set_role);
        roster_statements!(@role add = $add);

        async fn lock_administrators(
            &self,
            call: &$crate::service::Call<'_>,
            tx: &mut $crate::service::ManageTx,
        ) -> $crate::error::Result<u64> {
            let role = Self::ADMINISTRATOR;
            ::liberty_store::ManageCatalog::$lock_holders(tx.conn(), call.scope(), self.0, role)
                .await
                .map_err($crate::service::target_gone)
        }
    };
    (@account $method:ident = $store:ident -> $output:ty) => {
        async fn $method(
            &self,
            call: &$crate::service::Call<'_>,
            tx: &mut $crate::service::ManageTx,
            user: &::liberty_core::UserId,
        ) -> $crate::error::Result<$output> {
            ::liberty_store::ManageCatalog::$store(tx.conn(), call.scope(), self.0, user)
                .await
                .map_err($crate::service::target_gone)
        }
    };
    (@role $method:ident = $store:ident) => {
        async fn $method(
            &self,
            call: &$crate::service::Call<'_>,
            tx: &mut $crate::service::ManageTx,
            user: &::liberty_core::UserId,
            role: &str,
        ) -> $crate::error::Result<::liberty_store::MemberWrite> {
            let place = (self.0, user);
            ::liberty_store::ManageCatalog::$store(tx.conn(), call.scope(), place, role)
                .await
                .map_err($crate::service::target_gone)
        }
    };
}

pub(in crate::command::access) use roster_statements;

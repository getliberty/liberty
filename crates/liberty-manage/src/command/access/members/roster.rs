//! A project's direct members as the shared membership steps see them
//! (`access::roster`): project roles are stored names ([`RoleName`], custom
//! roles included), bounded by the role ceiling as an invitation's are, and
//! [`ProjectRoster`] runs the member statements on one project (the
//! project row is locked first, so changes to one project's members run
//! one at a time).
//! Human review: auth (privilege through role changes), the lock order.

use liberty_auth::RoleName;
use liberty_core::{ProjectId, UserId};
use liberty_store::StoreError;

use super::Summary;
use crate::command::access::roster::{Roster, TenantRole, roster_statements};
use crate::command::invites::{role_refusal, within_ceiling};
use crate::error::{Conflict, Error, Missing, Result, ValidationError};
use crate::policy::ProjectRole;
use crate::service::Call;

impl TenantRole for RoleName {
    fn requested(role: &str) -> std::result::Result<Self, ValidationError> {
        Self::new(role).map_err(|error| ValidationError::Field {
            field: "role",
            reason: role_refusal(&error),
        })
    }

    /// `roles` holds only valid names.
    fn stored(role: &str) -> Result<Self> {
        Self::new(role).map_err(|error| {
            Error::Store(StoreError::InvalidStoredValue {
                column: "memberships.role_name",
                value: role.to_owned(),
                reason: error.to_string(),
            })
        })
    }

    fn stored_name(&self) -> &str {
        self.as_str()
    }

    fn within_ceiling(&self, call: &Call<'_>) -> Result<()> {
        within_ceiling(call, self.as_str())
    }
}

/// One project's direct members.
pub(crate) struct ProjectRoster<'p>(pub(in crate::command::access) &'p ProjectId);

impl Roster for ProjectRoster<'_> {
    type Role = RoleName;
    type Summary = Summary;
    const ADMINISTRATOR: &'static str = ProjectRole::Administrator.name();
    const LAST: Conflict = Conflict::LastAdministrator;
    const NO_MEMBER: Error = Error::NotFound(Missing::Member);

    fn summary(user: &UserId, role: &RoleName) -> Summary {
        Summary {
            user_id: user.clone(),
            role_name: role.as_str().to_owned(),
        }
    }

    roster_statements!(
        lock_member,
        lock_role_holders,
        set_member_role,
        add_member,
        remove_member
    );
}

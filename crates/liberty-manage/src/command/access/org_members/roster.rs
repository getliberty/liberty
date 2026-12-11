//! An organization's members as the shared membership steps see them
//! (`access::roster`): organization roles are built in only
//! ([`OrganizationRole`]), so a name outside them is refused before any
//! store read, and the role ceiling compares the management grants they
//! give. [`OrganizationRoster`] runs the member statements on one
//! organization (its row locked first, one level above a project's lock
//! order: organization, member, holders).
//! Human review: auth, the lock order.

use liberty_core::{OrganizationId, UserId};

use super::Summary;
use crate::command::access::roster::{Roster, TenantRole, roster_statements};
use crate::error::{Conflict, Error, Missing, Result, ValidationError};
use crate::policy::OrganizationRole;
use crate::service::Call;

impl TenantRole for OrganizationRole {
    fn requested(role: &str) -> std::result::Result<Self, ValidationError> {
        Self::from_input(role)
    }

    fn stored(role: &str) -> Result<Self> {
        Ok(Self::from_stored(role)?)
    }

    fn stored_name(&self) -> &str {
        self.name()
    }

    /// The caller holds every grant the role gives (`RoleCeiling`, as for
    /// project roles).
    fn within_ceiling(&self, call: &Call<'_>) -> Result<()> {
        if call.ceiling().admits_organization(*self) {
            Ok(())
        } else {
            Err(Error::AboveRoleCeiling {
                role: self.name().to_owned(),
            })
        }
    }
}

/// One organization's members.
pub(crate) struct OrganizationRoster<'o>(pub(super) &'o OrganizationId);

impl Roster for OrganizationRoster<'_> {
    type Role = OrganizationRole;
    type Summary = Summary;
    const ADMINISTRATOR: &'static str = OrganizationRole::Administrator.name();
    const LAST: Conflict = Conflict::LastOrganizationAdministrator;
    const NO_MEMBER: Error = Error::NotFound(Missing::OrganizationMember);

    fn summary(user: &UserId, role: &OrganizationRole) -> Summary {
        Summary {
            user_id: user.clone(),
            role_name: role.name().to_owned(),
        }
    }

    roster_statements!(
        lock_organization_member,
        lock_organization_role_holders,
        set_organization_member_role,
        add_organization_member,
        remove_organization_member
    );
}

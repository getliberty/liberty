//! Access control storage (`users`, `roles`, `memberships`, `sessions`,
//! migration `0013_access.sql`; `robots`, `robot_memberships`,
//! `organization_memberships`, `invitations`, `instance_admins`, migration
//! `0024_access.sql`). Human review: auth.

mod catalog;
mod error;
mod memberships;
mod mgmt;
mod roles;
mod sessions;
mod system_groups;
mod users;

pub use catalog::AccessCatalog;
pub use error::AccessError;
pub(crate) use error::timestamp;
pub use memberships::{Memberships, StoredMembership};
pub use mgmt::{
    DirectProjectMember, HumanAdminGrant, InstanceAdmins, InstanceBootstrap, Invitations, NewRobot,
    OrganizationMemberships, PendingInvitations, PresentedPrincipal, PrincipalKind,
    ResolvedOrganizationMembership, ResolvedPrincipal, ResolvedPrincipalMemberships,
    ResolvedProjectMembership, RobotMemberships, RobotResourceKind, Robots, StoredInstanceAdmin,
    StoredInvitation, StoredOrganizationMembership, StoredRobot, StoredRobotMembership,
};
pub(crate) use mgmt::{InvitationRow, debug_draft, decode_invitation};
pub use roles::{
    NewRole, RoleTitleBytes, RoleTitles, Roles, StoredGrant, StoredRole, decode_stored_grants,
    encode_stored_grants,
};
pub use sessions::{ActiveSession, NewSession, Sessions, StoredSession};
pub(crate) use system_groups::list_for_project_on;
pub use system_groups::{
    PROJECTED_GROUPS_HINT, SYSTEM_GROUP_ID_PREFIX, SYSTEM_GROUP_TYPE, SystemGroupRow, SystemGroups,
    is_system_group_id, reject_system_group_write, role_name_from_system_group_id, system_group_id,
};
pub use users::{
    AdminInviteAccount, AdminInviteDraft, DirectoryUser, ExternalIdentity, IdentityError, NewUser,
    PendingAdminInvite, StoredUser, Users,
};

//! Management-plane access tables (`0024_access.sql`; task MF2): robots,
//! robot memberships, organization memberships, invitations, instance
//! administrators, and single-round-trip principal resolution. Human review:
//! auth.
//! - `bootstrap`: the first instance and organization administrator.
//! - `content`: active direct content memberships.
//! - `pending_invitations`: pending invitation counts per project.
//! - `robot_draft`: how both robot writers show a robot to create.

mod bootstrap;
mod content;
mod instance_admins;
mod invitations;
mod organization_memberships;
mod pending_invitations;
mod principal;
mod robot_draft;
mod robot_memberships;
mod robots;

pub use bootstrap::InstanceBootstrap;
pub use content::DirectProjectMember;
pub(super) use instance_admins::insert_grant;
pub use instance_admins::{HumanAdminGrant, InstanceAdmins, PrincipalKind, StoredInstanceAdmin};
pub(crate) use invitations::{InvitationRow, decode_row as decode_invitation};
pub use invitations::{Invitations, StoredInvitation};
pub use organization_memberships::{OrganizationMemberships, StoredOrganizationMembership};
pub use pending_invitations::PendingInvitations;
pub use principal::{
    PresentedPrincipal, ResolvedOrganizationMembership, ResolvedPrincipal,
    ResolvedPrincipalMemberships, ResolvedProjectMembership,
};
pub(crate) use robot_draft::debug_draft;
pub use robot_memberships::{RobotMemberships, RobotResourceKind, StoredRobotMembership};
pub use robots::{NewRobot, Robots, StoredRobot};

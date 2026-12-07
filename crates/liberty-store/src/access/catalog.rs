//! [`AccessCatalog`]: entry point for users, project memberships, sessions,
//! roles, projected `system.group` rows (`0013_access.sql`), and management
//! access tables (`0024_access.sql`: robots, robot memberships, organization
//! memberships, invitations, instance administrators).

use crate::pool::TrackedPool;

use super::{
    InstanceAdmins, Invitations, Memberships, OrganizationMemberships, RobotMemberships, Robots,
    Roles, Sessions, SystemGroups, Users,
};

/// Access-control tables on [`Store::access`](crate::Store::access).
#[derive(Debug, Clone, Copy)]
pub struct AccessCatalog<'c> {
    pub(super) pool: &'c TrackedPool,
}

impl<'c> AccessCatalog<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }

    /// User accounts (`public.users`).
    pub fn users(&self) -> Users<'c> {
        Users::new(self.pool)
    }

    /// Project memberships (`public.memberships`).
    pub fn memberships(&self) -> Memberships<'c> {
        Memberships::new(self.pool)
    }

    /// Bearer sessions (`public.sessions`).
    pub fn sessions(&self) -> Sessions<'c> {
        Sessions::new(self.pool)
    }

    /// Per-project roles (`public.roles`).
    pub fn roles(&self) -> Roles<'c> {
        Roles::new(self.pool)
    }

    /// Projected `system.group` documents over `public.roles` and
    /// `public.memberships`.
    pub fn system_groups(&self) -> SystemGroups<'c> {
        SystemGroups::new(self.pool)
    }

    /// Robot API tokens (`public.robots`).
    pub fn robots(&self) -> Robots<'c> {
        Robots::new(self.pool)
    }

    /// Robot resource memberships (`public.robot_memberships`).
    pub fn robot_memberships(&self) -> RobotMemberships<'c> {
        RobotMemberships::new(self.pool)
    }

    /// Organization user memberships (`public.organization_memberships`).
    pub fn organization_memberships(&self) -> OrganizationMemberships<'c> {
        OrganizationMemberships::new(self.pool)
    }

    /// Project invitations (`public.invitations`).
    pub fn invitations(&self) -> Invitations<'c> {
        Invitations::new(self.pool)
    }

    /// Instance administrators (`public.instance_admins`).
    pub fn instance_admins(&self) -> InstanceAdmins<'c> {
        InstanceAdmins::new(self.pool)
    }
}

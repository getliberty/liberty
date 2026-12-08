//! Management-plane access foundation tests (`0024_access.sql`; task MF2):
//! zero-loss M2 token migration, robots, robot memberships, organization
//! memberships, invitations, and instance administrators.

mod instance_admins;
mod invitations;
mod migration;
mod organization_memberships;
mod robots;
mod robots_constraints;
mod support;

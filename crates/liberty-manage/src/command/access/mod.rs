//! Commands that grant project and organization access to people and
//! robots.
//! - `permissions`: the caller's own tenant grants.
//! - `me`: the caller, its roles and the roles it may assign.
//! - `org_members`: people's organization roles.
//! - `roster`: the steps project and organization member changes share
//!   (the role ceiling and last-administrator check, a role change, a
//!   removal), written once for both.
//! - `invites`: invitations to a project and accepting them.
//! - `access_requests`: users asking to join a project or for another role.
//! - `ids`: fresh ids for stored robots, invitations, access requests and
//!   webhooks.

pub mod access_requests;
pub(super) mod ids;
pub mod invites;
pub mod me;
pub mod members;
pub mod org_members;
pub mod permissions;
mod roster;
pub mod tokens;

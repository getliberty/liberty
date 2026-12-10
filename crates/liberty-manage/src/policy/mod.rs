//! Who may run a command: Sanity's permission names (`permission`), sets of
//! them (`permission_set`), the built-in roles (`role_permissions`), what a
//! principal holds at a target (`scope`), the check against a command's
//! requirement and the least role that meets it (`authorize`); which roles
//! a caller may assign (`role_ceiling`), how invitations accept
//! (`invitation`), and who may ask for access and for how long a request
//! counts (`access_request`).

mod access_request;
mod authorize;
mod invitation;
mod permission;
mod permission_set;
mod role_ceiling;
mod role_permissions;
mod scope;

pub(crate) use access_request::AccessRequestPolicy;
pub(crate) use authorize::{SoleRole, Standing, authorize, least_role, meets};
pub(crate) use invitation::InvitationPolicy;
pub use permission::{Action, Resource, ResourceLevel, ResourcePermission, UnknownPermissionName};
pub use permission_set::PermissionSet;
pub(crate) use role_ceiling::{AssignedRole, RoleCeiling};
pub use role_permissions::{OrganizationRole, ProjectRole};
pub use scope::{Memberships, OrganizationMembership, ProjectMembership};

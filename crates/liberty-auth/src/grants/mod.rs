//! Document grants: permissions, role definitions, built-in role names,
//! grant filter compilation and evaluation (M5 Tasks G1, G2a and G2b).
//! Human review: grants.
//! - `resolve`: Project role lookup and per-permission grant composition.

mod builtin;
mod compile;
mod evaluate;
mod grant;
mod resolve;
mod role;
mod scheduler;

pub use builtin::{
    addon_grants_for_role, builtin_compiled, builtin_definition, builtin_role_labels,
    builtin_role_names,
};
pub use compile::{CompiledGrants, GrantCompiler};
pub use grant::{Grant, Permission, dataset_grants};
pub use resolve::LoadedRoles;
pub use role::{
    GrantError, GrantSpec, MAX_ROLE_NAME_BYTES, PermissionSet, RoleDefinition, RoleName,
    RoleNameError,
};
pub use scheduler::RoleScheduledPublishAuthorizer;

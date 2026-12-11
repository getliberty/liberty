//! The endpoint extension point: specs, scope checks, the host rules (CDN
//! host, path project), centralized auth rules, grant resolution and the
//! shared 501.
//! - `management`: global credential checks and command dispatch.
//! - `html`: shared HTML output encoding.

mod auth_rules;
mod endpoint;
mod grants;
mod host_rules;
pub(crate) mod html;
mod management;
mod not_implemented;

pub(crate) use auth_rules::enforce;
pub(crate) use endpoint::{AuthNeed, BodyLimit, Compression, EndpointSpec, Handler, Scope};
pub(crate) use grants::{
    GrantLookup, GrantResolver, ResolvedCommitAccess, ResolvedReadAccess, compiled_queries_for,
    grant_error, require_parent_write_access, resolve_dataset_grants,
};
pub(crate) use host_rules::scoped;
pub(crate) use management::{
    Answers, IntoDelete, Management, ManagementCall, MethodCommands, delete_with,
};
pub(crate) use not_implemented::{apply_method_fallback, not_implemented, or_not_implemented};

//! What may enter an audit row: an allowlist by type. A command describes
//! its change as [`Fields`], and a field takes only an [`Auditable`] value:
//! ids, role names, flags, numbers and the wire names of this crate's
//! enums. The trait is sealed, so no other crate can add a type to the
//! list. Free text, tokens, secrets and digests implement nothing here, not
//! even as a leaked `&'static str`, so they cannot be written into an audit
//! row or a dry-run plan:
//!
//! ```compile_fail
//! use liberty_manage::Fields;
//! let token = String::from("olsk_secret");
//! Fields::new().with("token", &token); // String is not Auditable
//! ```
//!
//! ```compile_fail
//! use liberty_manage::Fields;
//! let token: &'static str = String::from("olsk_secret").leak();
//! Fields::new().with("token", &token); // nor is &'static str
//! ```

use liberty_core::{
    AccessRequestId, AclMode, ContentMcpPolicy, CorsOriginId, DatasetName, DatasetSelector,
    DocumentId, GraphqlTag, InviteId, KeyId, OrganizationId, ProjectId, ReleaseId, RobotId,
    TransactionId, UserId, WebhookId,
};
use serde::Serialize;
use serde_json::{Map, Value};

use liberty_auth::RoleName;

use crate::command::access_requests::{RequestKind, RequestStatus};
use crate::command::invites::InviteStatus;
use crate::cors::CorsOrigin;
use crate::policy::{Action, OrganizationRole, ProjectRole, Resource, ResourcePermission};

/// The seal: a public trait in a private module, so only this crate can
/// implement [`Auditable`].
mod sealed {
    pub trait Sealed {}
}

/// A value that may appear in an audit row: only the types this module
/// lists, none of which can hold a secret.
pub trait Auditable: sealed::Sealed {
    /// The value as the audit row shows it.
    fn audit_value(&self) -> Value;
}

/// Lists each `$ty` as auditable, shown as `$show` of `$value: &$ty`.
macro_rules! auditable {
    ($($ty:ty),+ => |$value:ident| $show:expr) => {$(
        impl sealed::Sealed for $ty {}

        impl Auditable for $ty {
            fn audit_value(&self) -> Value {
                let $value = self;
                $show
            }
        }
    )+};
}

// Ids and permission names are their text.
auditable!(
    ProjectId,
    DatasetName,
    DatasetSelector,
    DocumentId,
    ReleaseId,
    TransactionId,
    OrganizationId,
    UserId,
    RobotId,
    WebhookId,
    InviteId,
    AccessRequestId,
    GraphqlTag,
    // A key-encryption key's id names the key, never its bytes.
    KeyId,
    ResourcePermission,
    // ASCII letters, digits, `-` and `_` only: a role's name, never free text.
    RoleName
    => |id| Value::String(id.to_string())
);

// Flags and counts are JSON booleans and numbers.
auditable!(bool, u32, u64, i64 => |value| Value::from(*value));

// An instant is its RFC 3339 text in UTC, with microseconds (`audit.prune`'s
// cutoff): a time, never free text.
auditable!(liberty_core::Timestamp => |at| Value::String(at.event_text()));

// A network is its CIDR text (`hook.allow_network`): addresses, no secret.
auditable!(ipnet::IpNet => |net| Value::String(net.to_string()));

// A numeric id is a JSON number.
auditable!(CorsOriginId => |id| Value::from(id.into_inner()));

// A CORS origin is its normalised text: a parsed `scheme://host[:port]`
// (no path, query or user info) or `*`, `null`, `file:///*`.
auditable!(CorsOrigin => |origin| Value::String(origin.as_str().to_owned()));

// A dataset's ACL mode and a project's Content MCP policy are their wire names.
auditable!(AclMode => |mode| Value::String(mode.as_str().to_owned()));
auditable!(ContentMcpPolicy => |policy| Value::String(policy.as_str().to_owned()));

// Wire-name enums are their wire name, fixed at compile time.
auditable!(
    Resource,
    Action,
    ProjectRole,
    OrganizationRole,
    InviteStatus,
    RequestKind,
    RequestStatus
    => |wire| Value::String(wire.name().to_owned())
);

// A list of project roles is a JSON array of their wire names.
impl sealed::Sealed for Vec<ProjectRole> {}

impl Auditable for Vec<ProjectRole> {
    fn audit_value(&self) -> Value {
        self.iter().map(ProjectRole::audit_value).collect()
    }
}

/// Named audit values, in insertion order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Fields(Map<String, Value>);

impl Fields {
    /// No fields.
    pub fn new() -> Self {
        Self::default()
    }

    /// `self` with `name` set to `value`.
    #[must_use]
    pub fn with(mut self, name: &'static str, value: &impl Auditable) -> Self {
        self.0.insert(name.to_owned(), value.audit_value());
        self
    }
}

/// What a command changed: the auditable fields before and after.
#[derive(Debug, Clone, Default, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<Fields>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<Fields>,
}

impl Change {
    /// Something new, with these fields.
    pub fn created(after: Fields) -> Self {
        Self {
            before: None,
            after: Some(after),
        }
    }

    /// Something changed from `before` to `after`.
    pub fn updated(before: Fields, after: Fields) -> Self {
        Self {
            before: Some(before),
            after: Some(after),
        }
    }

    /// Something removed, that had these fields.
    pub fn deleted(before: Fields) -> Self {
        Self {
            before: Some(before),
            after: None,
        }
    }
}

//! Dataset access: who may read a dataset without a grant (`acl_mode`:
//! [`AclMode`]), the document permissions a role grants, with the one
//! text of a refusal for want of one (`permission`: [`Permission`]), and
//! the per-project Content MCP ceiling (`content_mcp_policy`:
//! [`ContentMcpPolicy`]).

mod acl_mode;
mod content_mcp_policy;
mod permission;

pub use acl_mode::{AclMode, AclModeError};
pub use content_mcp_policy::{ContentMcpPolicy, ContentMcpPolicyError};
pub use permission::{Permission, UnknownPermission, insufficient_permissions};

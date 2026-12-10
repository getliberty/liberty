//! Who a management call acts as: a network [`Principal`] (the shared
//! [`liberty_core::PrincipalId`]), or the local operator; the audit log's
//! [`AuditActorKind`] (the store's) names which.

use liberty_store::AuditActorKind;

/// A user or robot: who a call over HTTP or MCP acts as. The local operator
/// is not a principal: only `CallContext::local_cli` names it.
pub use liberty_core::PrincipalId as Principal;

/// The audit log's `actor_kind` for `principal`.
pub(crate) const fn actor_kind(principal: &Principal) -> AuditActorKind {
    match principal {
        Principal::User(_) => AuditActorKind::User,
        Principal::Robot(_) => AuditActorKind::Robot,
    }
}

//! Identifiers of the management plane: organizations, robots, webhooks,
//! invitations, GraphQL tags and key-encryption keys (one text grammar,
//! `segment`), CORS origin ids, audit event ids, the dataset selector of
//! a webhook, and the e-mail address of an account or invitation.

mod audit_event;
mod cors_origin;
pub(crate) mod dataset_selector;
pub(crate) mod email;
mod principal;
pub(crate) mod segment;

pub use audit_event::AuditEventId;
pub use cors_origin::{CorsOriginId, CorsOriginIdError};
pub use dataset_selector::DatasetSelector;
pub use email::{EmailAddress, EmailError};
pub use principal::PrincipalId;
pub use segment::{
    AccessRequestId, GraphqlTag, InviteId, KeyId, OrganizationId, RobotId, SegmentIdError,
    SegmentIdKind, UserId, WebhookId,
};

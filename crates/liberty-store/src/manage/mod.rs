//! The management catalog: every statement scoped to a [`TenantScope`]
//! (`scope`, which states the one scoped-query pattern and lock order),
//! resolved from [`ScopeGrants`] (`grants`, visibility rules) via
//! [`ScopeIssuer`], over organizations, projects (invitations, access
//! requests), datasets, CORS origins, project robots (API tokens),
//! GraphQL APIs, webhooks (network allowlist and key registry), the audit
//! log (`audit`), and savepoint-guarded writes (`savepoint`).

// `column_text!` is declared first, so every module below sees it.
#[macro_use]
mod column_text;

mod audit;
mod cors;
mod datasets;
mod grants;
mod graphql_apis;
mod organizations;
mod projects;
mod purge;
mod robots;
mod savepoint;
mod scope;
mod webhooks;

pub use audit::{
    AuditActivity, AuditActorKind, AuditCutoff, AuditFrontEnd, AuditRecord, AuditRowOutcome,
    QueueHealthRow,
};
pub use cors::{CorsGeneration, CorsOriginRow, ProjectCors};
pub use datasets::{
    DatasetChange, ForkDataset, ForkPoint, ForkedDataset, ManifestHeader, NewDataset,
};
pub use grants::{OrganizationGrant, OrganizationStanding, ScopeGrants};
pub use graphql_apis::{DeployedGraphqlApi, GraphqlApiRow};
pub use organizations::{
    ChangedTenant, OrganizationChange, OrganizationDeleteBlocker, OrganizationDraft,
    OrganizationName, OrganizationRow,
};
pub use projects::{
    AccessRequestCreation, AccessRequestDraft, AccessRequestKind, AccessRequestLock,
    AccessRequestStanding, AccessRequestStatus, CappedCount, DatasetActivityRow, FirstMember,
    FirstOrigin, InvitationAcceptance, InvitationDraft, InvitationInviter, InvitationIssue,
    Inviter, LockedInvitation, LockedMember, MemberCountRow, MemberRow, MemberWrite,
    ProjectDeleteBlocker, ProjectDraft, ProjectStorageRow, StoredAccessRequest, WebhookHealthRow,
};
pub use purge::{DEFAULT_DATASET_PURGE_BATCH, DatasetPurgeOptions, PurgeReport};
pub use robots::{LockedRobot, ProjectRobot, RobotDraft};
pub(crate) use savepoint::{Refusal, settle};
pub(crate) use scope::joined;
pub use scope::{
    ManageCatalog, ScopeIssuer, ScopedOrganization, ScopedProject, TenantScope, Visibility,
};
pub use webhooks::{
    AttemptFilter, AttemptRecord, ClaimedMessage, CursorLock, DeliveryHook, FailureReason,
    KeyRecord, KeyRegistration, KeyRetirement, KeyRotation, KeyState, LogPage, MessageStatus,
    NewMessage, NextState, RewrapKeys, SealedChange, SealedRow, StoredAttempt, StoredMessage,
    StoredSettings, WebhookOutbox, WebhookRow, WebhookSettings,
};

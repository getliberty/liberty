//! PostgreSQL schema, migrations, catalog, fetch, seed, perspectives, pushdown and the
//! `DocumentSource` the GROQ evaluator reads from. All SQL, the pool and the
//! store's configuration live in this crate.
//!
//! # Architecture
//!
//! [`Store`] owns a `PgPool` and delegates: `catalog` (projects, datasets,
//! key-value), `manage` (the tenant-scoped management catalog: organizations,
//! projects, datasets, CORS origins, GraphQL APIs), `documents` (body type,
//! visibility, fetch), `seed` (import and offline rehearsal),
//! `perspective` (overlay reference semantics), `pushdown` (`ScanRequest` →
//! SQL) and `source` ([`PgSource`]).
//! M2 adds `write` (commit and sequence, D*), `log` (the sequenced log)
//! and `history` (reads over the log). M5 adds `release` (atomic release
//! execution and the scheduled-publish worker), history maintenance/squashing,
//! `catalog::Addons` (`dataset_addons`), and `access` (users, memberships,
//! sessions, roles, `system.group` projections; migration `0013_access.sql`)
//! plus [`ReadGrant`] beside [`ReadAccess`].
//! Document bodies cross the boundary only as [`DocumentBody`].
//!
//! ## Invariants
//!
//! - **Bodies round-trip exactly:** `documents.body` is `text` (the bytes
//!   as written, key order kept); `jsonb` appears only as the virtual `doc`
//!   column and the shadow `idx` (`documents::shadow`) for predicates and
//!   expression indexes. No check parses a body: the writer validates it.
//!   (checked: `tests/it/write/layout.rs`)
//! - **The schema is the binary's:** `serve` refuses a database with
//!   pending, changed or unknown migrations. (checked: `ensure_migrated`
//!   tests)
//! - **Every operation is scoped** to a [`DatasetHandle`] resolved from an
//!   `liberty_core::DatasetScope`. (review)
//! - **Every management statement is tenant-scoped:** it takes a
//!   [`TenantScope`] (no public constructor) and filters on its ids; a foreign
//!   row answers the same `NotFound` as a missing one. (checked:
//!   `every_statement_filters_on_the_scope`, `liberty-manage`'s
//!   `tenant_isolation_holds_for_every_command`; human review: tenancy)
//! - **A deleted dataset is gone:** every statement in `src/` reads and
//!   changes datasets through the `live_datasets` view (migration 0023);
//!   only `INSERT` and listed exceptions name the table. (checked:
//!   `no_statement_reads_the_datasets_table`; human review)
//! - **Pushdown never changes results:** anything SQL cannot express
//!   exactly is left to the evaluator. (checked: R2 property tests)
//! - **Reads use committed state only** (`documents`). Historical log
//!   walks also undo committed edits still in `txn_pending` when starting
//!   from the current row. (checked: `tests/it/commit/tail_reads.rs`)
//! - **Every request's document write goes through
//!   `liberty_write.commit_txn`** (`Store::commit`), guarded by its
//!   revision or its absence, in id order after its family locks; writers
//!   never `NOTIFY`. The seed import is the one other writer until it
//!   takes the commit's locks (audit `store/import-races-writers`).
//!   (checked: `tests/it/write/`, `tests/it/consistency/`; human review:
//!   transactions and concurrency)
//! - **A commit's guards are its reads' snapshots:** named documents are
//!   guarded by the revision (or absence) the read step saw; documents a
//!   query selection picked, by their revision in the selection's own
//!   snapshot. A document a selection did not pick (a phantom) and a
//!   no-op write are guarded by nothing: the commit is true of those
//!   snapshots, not of commit time (`write::plan::select`). (checked:
//!   `write::commit::tests::selection`; human review)
//!
//! ## API boundary
//!
//! Public: `Store`, `StoreConfig`, `StoreOptions`, `PushdownMode`,
//! `PRIMARY_POOL_NAME`, `COMMIT_POOL_NAME`, `PoolObserver`, `PoolStats`, `StatementEvent`,
//! `StatementOutcome`, `DbOperation`,
//! `SystemClock` (the host's wall clock, `liberty_core::Clock`),
//! `new_document_id`, `new_transaction_id` (the one minting home of
//! server-generated ids),
//! `StoreError`, `RefusedWrite`, `SchemaMismatchKind`, `ScanLimitKind`, `PlanViolation`, `ExportSnapshotEnd`,
//! `Catalog`, `AccessGeneration` (human review: auth), `Addons`, `AddonProfile`,
//! `AddonProfileError`, `DatasetListing`,
//! `KeyValue`, `KeyValueEntry`, `SettingEntries`,
//! `RepeatedSettingKey`, `Preferences`, `PreferenceOwner`,
//! `StoredPreferences`, `NewProject`, `DEFAULT_ORGANIZATION`, the project
//! tokens (`Tokens`, `StoredToken`: the data plane's robot lookup; robots
//! are made and removed by the `token.*` management commands; human review:
//! auth), the management
//! catalog (`ManageCatalog`, `ScopeIssuer`, `TenantScope`,
//! `ScopedOrganization`, `ScopedProject`, `Visibility`, `ScopeGrants`,
//! `OrganizationGrant`, `OrganizationStanding`, `OrganizationRow`,
//! `OrganizationName`, `CorsOriginRow`, `ProjectCors`, `CorsGeneration`, `GraphqlApiRow`, `DeployedGraphqlApi`,
//! `ManifestHeader`, `WorkspaceManifest`, `ManifestDeployment`, `DatasetChange`, `NewDataset`,
//! `ForkDataset`, `ForkPoint`, `ForkedDataset`,
//! `AuditActivity`, `AuditCutoff`, `AuditRecord`, `AuditActorKind`, `AuditFrontEnd`, `AuditRowOutcome`,
//! `QueueHealthRow`,
//! `PurgeReport`, `DatasetPurgeOptions`, `DEFAULT_DATASET_PURGE_BATCH`,
//! `InvitationDraft`, `InvitationIssue`, `InvitationAcceptance`,
//! `StoredAccessRequest`, `AccessRequestKind`, `AccessRequestStatus`,
//! `AccessRequestDraft`, `AccessRequestStanding`, `AccessRequestCreation`,
//! `AccessRequestLock`, `LockedMember`, `MemberRow`, `MemberWrite`,
//! `ProjectDraft`, `FirstMember`, `FirstOrigin`, `WebhookRow`, `StoredSettings`,
//! `WebhookSettings`, `SealedChange`;
//! human review: auth, secrets),
//! `ProjectRow`, `DatasetRow`, `DatasetHandle`, `DatasetOrigin`,
//! `EmbeddingsInput`, `ProjectionTooLong`, `StoredEmbeddingsSettings`, `StoredEmbeddingsStatus`,
//! `StoredEmbeddingsStatusError`,
//! the access catalog (`AccessCatalog`, `AccessError`,
//! `AdminInviteAccount`, `AdminInviteDraft`, `PendingAdminInvite`,
//! `DirectoryUser`, `ExternalIdentity`, `IdentityError`, `Users`, `StoredUser`, `NewUser`, `Memberships`,
//! `StoredMembership`, `Sessions`, `StoredSession`, `ActiveSession`,
//! `NewSession`, `Roles`, `StoredGrant`, `StoredRole`, `NewRole`,
//! `decode_stored_grants`, `encode_stored_grants`, `SystemGroups`,
//! `SystemGroupRow`, `SYSTEM_GROUP_ID_PREFIX`, `PROJECTED_GROUPS_HINT`, `SYSTEM_GROUP_TYPE`,
//! `is_system_group_id`, `system_group_id`, `role_name_from_system_group_id`,
//! `reject_system_group_write`, `Robots`, `NewRobot`, `StoredRobot`,
//! `RobotResourceKind`, `RobotMemberships`, `StoredRobotMembership`,
//! `OrganizationMemberships`, `StoredOrganizationMembership`, `Invitations`,
//! `StoredInvitation`, `PendingInvitations`, `HumanAdminGrant`, `InstanceBootstrap`, `InstanceAdmins`, `PrincipalKind`,
//! `StoredInstanceAdmin`, `ResolvedPrincipal`, `PresentedPrincipal`, `ResolvedPrincipalMemberships`,
//! `ResolvedOrganizationMembership`, `ResolvedProjectMembership`; human review: auth),
//! `DocumentBody`, `ReadAccess` (and the sides of a change it shows: `VisibleSides`,
//! `GrantBoundary`; human review: auth), `ReadGrant`, `FetchRequest`, `RequestedId`, `Fetched`, `OmitReason`,
//! `IncomingReference`, `IncomingReferencesRequest`, `IncomingReferencesResult`,
//! the advisory-lock registry (`LockClass`; human review: concurrency),
//! `ExportRequest`, `ExportDocument`, `ExportPage`, `ExportPages`,
//! `ShadowRehearsal`, `ImportReport`, `ImportMode`, `ImportJob`, `ImportJobId`, `Checkpoint`,
//! `SourceOffset`, `SourcePosition`, `ResumableSource`, `DocumentNumber`,
//! `SkippedDocument`, `ChunkReport`, `CommittedChunk`, `ImportError`,
//! `AssetFieldKey`, `StagedAssetFields`, `ImportDocument`, `MissingAssets`, `ShapingFlags`,
//! `NdjsonDocuments`, `NdjsonError`,
//! `NdjsonErrorKind`, `read_ndjson`, `PgSource`, `PushdownPlanner`, `SqlPlanner`, `SqlPlan`,
//! `ScanView`, `ScanExplain`, `ScanSummary`, `ScanSummaries`, `Coverage`, `Fallback`, `PlanMode`, `index_ddl`,
//! `SortKeyIndex`, `SortKeyIndexes`, `DocumentIndex`, `DocumentIndexes`, `InvalidDocumentIndex`,
//! `overlay`, `present`, the commit API (`CommitRequest`, `CommitBody`,
//! `MutationBatch`, `ActionBatch`, `ReleaseBatch`, `VariantBatch`, `Author`, `CommitMode`, `CommitOutcome`, `CommitReceipt`, `CommitError`,
//! `InvalidWrite`, `WriteGrants`), the log (`Seq`, `LogEntry`, `LogRead`, `LogDocument`, `LogWakes`, `LogWake`, `PresenceNotifications`, `PresenceNotification`, `apply_effect`, `effects_of`, `effects_value`; the change model listeners and webhooks share: `ChangedTxn`, `ChangedDoc`, `ChangeKind`, `Body`, `Bodies`, `Materializer`, `BodyCache`, `NoCache`, `COLD_BATCH`, `LogError`, `Corruption`), the history reads (`HistoryPoint`, `EventsRequest`,
//! `EventsPage`, `DocumentEvent`, `DocumentEventKind`, `PublishCause`,
//! `ScheduleState`, `ReleaseActivityEvent`, `ReleaseActivityKind`, `ReleaseEventsCursor`,
//! `ReleaseEventsCursorError`, `ReleaseEventsPage`, `ReleaseEventsRequest`, `SquashedDocument`, `squash_transactions`, `TransactionsRequest`,
//! `TransactionPages`, `TransactionsPage`, `TransactionStream`, `HistoryTransaction`, `HistoryDocument`, `HistoryMaintenanceReport`, `run_history_maintenance`, `run_history_maintenance_once`),
//! the release scheduler (`AllowAllScheduledPublish`, `PublishAuthorization`,
//! `ReleaseSchedulerReport`, `ScheduledPublishAuthorizer`,
//! `run_release_scheduler`, `run_release_scheduler_once`), the live mirror state
//! (`MirrorStatus`, `MirrorStateRow`, `MirrorConfigRow`, `MirrorBaselineDoc`,
//! `MirrorOp`, `MirrorTxnInput`, `MirrorApplyOutcome`, `MirrorPromoteOutcome`),
//! and the asset catalog (`AssetBlobs`, `NewBlob`,
//! `StoredBlob`, `BlobClaim`, `AssetLookup`, `AssetPresence`, `AssetDocumentFacts`,
//! `GcCandidates`, `BlobGcVerdict`, `AssetAccess`, `AssetAccessError`;
//! human review: per-blob advisory lock and GC protocol), and the collaboration
//! stores (`CollaborationStoreHandle`, `CollaborationStores`, `StoredCommentRow`). Consumers: `auth`, `api`,
//! `server`, `manage`, `testkit`, benches. Human review required (transactions,
//! access).
//!
//! ## Testing
//!
//! `cargo nextest run -p liberty-store` (needs `DATABASE_URL`: `cargo xtask verify`
//! sets it, and nextest's `testdb` setup script (`.config/nextest.toml`) starts this
//! checkout's own Postgres and sets it otherwise; for plain `cargo test` run
//! `eval "$(cargo xtask testdb env)"`; a missing database fails, never skips). Static SQL is checked against `.sqlx/` offline data:
//! `cargo sqlx prepare --workspace --check`.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

// Declared first, so every module below sees `column_text!`.
#[macro_use]
mod column_text;

mod access;
mod assets;
mod catalog;
mod clock;
mod collaboration;
mod config;
mod documents;
mod error;
mod history;
mod locks;
mod log;
mod manage;
mod migrations;
mod mirror;
mod perspective;
mod pool;
mod pushdown;
mod release;
mod seed;
mod source;
#[cfg(test)]
mod sql_lint;
mod sqlstate;
mod store;
mod write;

pub use access::{
    AccessCatalog, AccessError, ActiveSession, AdminInviteAccount, AdminInviteDraft,
    DirectProjectMember, DirectoryUser, ExternalIdentity, HumanAdminGrant, IdentityError,
    InstanceAdmins, InstanceBootstrap, Invitations, Memberships, NewRobot, NewRole, NewSession,
    NewUser, OrganizationMemberships, PROJECTED_GROUPS_HINT, PendingAdminInvite,
    PendingInvitations, PresentedPrincipal, PrincipalKind, ResolvedOrganizationMembership,
    ResolvedPrincipal, ResolvedPrincipalMemberships, ResolvedProjectMembership, RobotMemberships,
    RobotResourceKind, Robots, RoleTitleBytes, RoleTitles, Roles, SYSTEM_GROUP_ID_PREFIX,
    SYSTEM_GROUP_TYPE, Sessions, StoredGrant, StoredInstanceAdmin, StoredInvitation,
    StoredMembership, StoredOrganizationMembership, StoredRobot, StoredRobotMembership, StoredRole,
    StoredSession, StoredUser, SystemGroupRow, SystemGroups, Users, decode_stored_grants,
    encode_stored_grants, is_system_group_id, reject_system_group_write,
    role_name_from_system_group_id, system_group_id,
};
pub use assets::{
    AssetAccess, AssetAccessError, AssetBlobs, AssetDocumentFacts, AssetLookup, AssetPresence,
    BlobClaim, BlobGcVerdict, BlobLockKey, GcClaim, GcCursor, GcObjectsError, GcOutcome, GcScan,
    NewBlob, StoredBlob, blob_lock_key,
};
pub use catalog::{
    AccessGeneration, AddonProfile, AddonProfileError, Addons, Catalog, DEFAULT_ORGANIZATION,
    DatasetHandle, DatasetListing, DatasetOrigin, DatasetRow, EmbeddingsInput, KeyValue,
    KeyValueEntry, ManifestDeployment, NewProject, PreferenceOwner, Preferences, ProjectRow,
    ProjectionTooLong, RepeatedSettingKey, SettingEntries, StoredEmbeddingsSettings,
    StoredEmbeddingsStatus, StoredEmbeddingsStatusError, StoredPreferences, StoredToken, Tokens,
    WorkspaceManifest,
};
pub use clock::SystemClock;
pub use collaboration::{
    CollaborationStoreHandle, CollaborationStores, LockedThreadSnapshot, StoredCommentRow,
    ThreadCommitError, ThreadCommitOutcome, ThreadPlan,
};
pub use config::{DatabaseUrl, PushdownMode, StoreConfig, StoreOptions};
pub use documents::{
    DocumentBody, ExportDocument, ExportPage, ExportPages, ExportRequest, FetchRequest, Fetched,
    GrantBoundary, IncomingReference, IncomingReferencesRequest, IncomingReferencesResult,
    OmitReason, ReadAccess, ReadGrant, RequestedId, VisibleSides,
};
pub use error::{
    ExportSnapshotEnd, PlanViolation, RefusedWrite, ScanLimitKind, SchemaMismatchKind, StoreError,
};
pub use history::{
    DocumentEvent, DocumentEventKind, EventsPage, EventsRequest, HistoryDocument,
    HistoryMaintenanceReport, HistoryPoint, HistoryTransaction, PublishCause, ReleaseActivityEvent,
    ReleaseActivityKind, ReleaseEventsCursor, ReleaseEventsCursorError, ReleaseEventsPage,
    ReleaseEventsRequest, ScheduleState, SquashedDocument, TransactionPages, TransactionStream,
    TransactionsPage, TransactionsRequest, run_history_maintenance, run_history_maintenance_once,
    squash_transactions,
};
/// The `autoGenerateArrayKeys` field of [`CommitRequest`], so a caller of
/// [`Store::commit`] needs no other crate.
pub use liberty_mutate::ArrayKeys;
pub use locks::LockClass;
pub use log::{
    Bodies, Body, BodyCache, COLD_BATCH, ChangeKind, ChangedDoc, ChangedTxn, Corruption,
    LogDocument, LogEntry, LogError, LogRead, LogWake, LogWakes, Materializer, NoCache,
    PresenceNotification, PresenceNotifications, Seq, SequencerSweeper, apply_effect, effects_of,
    effects_value,
};
pub use manage::{
    AccessRequestCreation, AccessRequestDraft, AccessRequestKind, AccessRequestLock,
    AccessRequestStanding, AccessRequestStatus, AttemptFilter, AttemptRecord, AuditActivity,
    AuditActorKind, AuditCutoff, AuditFrontEnd, AuditRecord, AuditRowOutcome, CappedCount,
    ChangedTenant, ClaimedMessage, CorsGeneration, CorsOriginRow, CursorLock,
    DEFAULT_DATASET_PURGE_BATCH, DatasetActivityRow, DatasetChange, DatasetPurgeOptions,
    DeliveryHook, DeployedGraphqlApi, FailureReason, FirstMember, FirstOrigin, ForkDataset,
    ForkPoint, ForkedDataset, GraphqlApiRow, InvitationAcceptance, InvitationDraft,
    InvitationInviter, InvitationIssue, Inviter, KeyRecord, KeyRegistration, KeyRetirement,
    KeyRotation, KeyState, LockedInvitation, LockedMember, LockedRobot, LogPage, ManageCatalog,
    ManifestHeader, MemberCountRow, MemberRow, MemberWrite, MessageStatus, NewDataset, NewMessage,
    NextState, OrganizationChange, OrganizationDeleteBlocker, OrganizationDraft, OrganizationGrant,
    OrganizationName, OrganizationRow, OrganizationStanding, ProjectCors, ProjectDeleteBlocker,
    ProjectDraft, ProjectRobot, ProjectStorageRow, PurgeReport, QueueHealthRow, RewrapKeys,
    RobotDraft, ScopeGrants, ScopeIssuer, ScopedOrganization, ScopedProject, SealedChange,
    SealedRow, StoredAccessRequest, StoredAttempt, StoredMessage, StoredSettings, TenantScope,
    Visibility, WebhookHealthRow, WebhookOutbox, WebhookRow, WebhookSettings,
};
pub use mirror::{
    MirrorApplyOutcome, MirrorBaselineDoc, MirrorConfigRow, MirrorDaemonLease, MirrorOp,
    MirrorPromoteOutcome, MirrorStateRow, MirrorStatus, MirrorTxnInput,
};
pub use perspective::{overlay, present};
pub use pool::{
    DbOperation, PRIMARY_POOL_NAME, PoolObserver, PoolStats, StatementEvent, StatementOutcome,
};
pub use pushdown::{
    Coverage, DocumentIndex, DocumentIndexes, Fallback, InvalidDocumentIndex, PlanMode,
    PushdownPlanner, ScanExplain, ScanSummaries, ScanSummary, ScanView, SortKeyIndex,
    SortKeyIndexes, SqlPlan, SqlPlanner, index_ddl,
};
pub use release::{
    AllowAllScheduledPublish, PublishAuthorization, ReleaseSchedulerReport,
    ScheduledPublishAuthorizer, run_release_scheduler, run_release_scheduler_once,
};
pub use seed::{
    AssetFieldKey, Checkpoint, ChunkReport, CommittedChunk, DocumentNumber, ImportDocument,
    ImportError, ImportJob, ImportJobId, ImportMode, ImportReport, MissingAssets, NdjsonDocuments,
    NdjsonError, NdjsonErrorKind, ResumableSource, ShadowRehearsal, ShapingFlags, SkippedDocument,
    SourceOffset, SourcePosition, StagedAssetFields, read_ndjson,
};
pub use source::PgSource;
pub use store::Store;
pub use write::{
    ActionBatch, Author, COMMIT_POOL_NAME, CommitBody, CommitError, CommitMode, CommitOutcome,
    CommitReceipt, CommitRequest, InvalidWrite, MutationBatch, ReleaseBatch, VariantBatch,
    WriteGrants, new_document_id, new_transaction_id,
};

//! Selected-project Content MCP port and shared operation types.

use futures_util::future::BoxFuture;
use liberty_core::{DatasetScope, DocumentId, ProjectId, Rev};
use liberty_wire::actions::Action as WireAction;
use serde_json::{Map, Value};

use crate::audit::{Change, Subject};
use crate::error::Missing;
use crate::{ProjectIdentity, Result};

/// Who selected the one project reachable on this connection.
pub enum Selection {
    /// Local configuration for one stdio process.
    Local(ProjectId),
    /// A signed project claim on each request. No default project.
    Issuer,
}

/// The part of a read that cannot change its authorized dataset.
pub enum Read {
    /// Single-document lookup.
    Document(DocumentId),
    /// GROQ evaluation with a published default.
    Query {
        /// GROQ expression.
        text: String,
        /// Wire value validated by the same versioned parser as an HTTP read.
        perspective: Option<String>,
        /// Separate query parameters.
        params: Map<String, Value>,
    },
}

/// How a destructive content write binds confirmation to its target row.
pub struct ConfirmTarget {
    /// Subject named in `ConfirmQuestion` and typed by the person confirming.
    pub subject: Subject,
    /// Document id(s) to check in `public.documents` for `RowIdentity`
    /// (`created_at` micros). First existing row binds the confirmation.
    pub doc_ids: Vec<DocumentId>,
    /// What `Missing` variant to report when no target row exists.
    pub missing: Missing,
}

/// How a content write interacts with Content MCP policy and confirmation.
pub enum WriteGuard {
    /// Standard write: enforced by the catalog row's `ContentMcpPolicy`.
    Standard,
    /// Unconditionally destructive (`publish` + typed-id elicitation).
    Destructive(ConfirmTarget),
    /// Draft/version discard: allowed at `drafts` without elicitation ONLY when
    /// `!purge` and every revision of `target_doc` was written by the caller;
    /// otherwise requires `publish` + typed-id elicitation.
    Discard {
        /// The draft (`drafts.*`) or version (`versions.<rel>.*`) id.
        target_doc: DocumentId,
        /// Whether history purge was requested (always requires `publish`).
        purge: bool,
        /// Confirmation target when escalated to `publish`.
        confirm: ConfirmTarget,
    },
}

/// One validated content write converted into the exact wire action
/// `/data/actions` decodes and commits.
pub struct Write {
    /// Wire action decoded and committed by the HTTP actions path.
    pub action: WireAction<Value, Value>,
    /// Audit subject for dry-run plans and confirmation questions.
    pub subject: Subject,
    /// Auditable change summary for dry-run plans (ids only, never content).
    pub change: Change,
    /// Policy escalation and confirmation rules for this write.
    pub guard: WriteGuard,
}

/// Selected-project content port. Implementations consume the project proof,
/// enforce dataset visibility and document grants, and execute reads/writes
/// through the HTTP data-plane pipeline.
pub trait Reader: Send + Sync {
    /// Resolve this read under the current identity. Never echo input in errors.
    fn read(
        &self,
        identity: ProjectIdentity,
        scope: DatasetScope,
        read: Read,
    ) -> BoxFuture<'_, Result<Value>>;

    /// Execute this wire action through the HTTP `/data/actions` decode and
    /// `Store::commit` path under the current identity. When `dry_run` is
    /// `true`, runs with `CommitMode::DryRun` (enforcing all grants and
    /// validation without persisting). When `if_revision` is `Some(rev)`, pins
    /// a discard action to that expected `_rev` so concurrent edits abort with
    /// a revision conflict instead of being overwritten.
    fn write(
        &self,
        identity: ProjectIdentity,
        scope: DatasetScope,
        action: WireAction<Value, Value>,
        dry_run: bool,
        if_revision: Option<Rev>,
    ) -> BoxFuture<'_, Result<Value>>;
}

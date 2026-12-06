//! Why a commit failed, typed so the API maps each variant to one status
//! and `error.type`.

use liberty_core::{DocumentId, Permission, ReleaseId};
use liberty_mutate::{ActionErrorKind, MutationError, ReleaseError, VariantError};

use crate::StoreError;

/// Why a commit failed. Nothing was written in any case.
#[derive(Debug, thiserror::Error)]
pub enum CommitError {
    /// The dataset already holds a transaction with this id (C2: 409
    /// `transactionAlreadyExistsError`; Studio treats it as success).
    #[error("a transaction with this id already exists")]
    TransactionExists,
    /// Concurrent writers kept invalidating the plan, past the retry
    /// budget, or a lock was not had in time (409
    /// `transactionConflictError`; the client retries with the same id).
    #[error("the transaction conflicted with concurrent writes")]
    Conflict,
    /// The connection failed after the commit was sent and whether it
    /// committed could not be settled in time (503): the client retries
    /// with the same `transactionId`, which answers either way.
    #[error("the outcome of the transaction is unknown")]
    OutcomeUnknown,
    /// The dataset's log stamping halted on this node after a chain
    /// violation (`OL900`), so it takes no commits until an operator
    /// restarts the node (503; runbook "Sequencing halted").
    #[error("sequencing of this dataset halted; an operator must intervene")]
    SequencingHalted,
    /// A mutation cannot be applied (409 or 400 by kind, with its index).
    #[error(transparent)]
    Mutation(Box<MutationError>),
    /// Action `index` of an actions request cannot be carried out (404,
    /// 409 or 400 by kind); a mutation it expanded to that cannot be
    /// planned is [`ActionErrorKind::Mutation`].
    #[error("action {index}: {kind}")]
    Action {
        /// The action's position in the request (0-based).
        index: usize,
        /// Why.
        kind: Box<ActionErrorKind>,
    },
    /// Release action `index` of a release actions request cannot be carried
    /// out (404, 409, 400, or limit exceeded).
    #[error("release action {index}: {kind}")]
    Release {
        /// The action's position in the request (0-based).
        index: usize,
        /// Why.
        kind: Box<ReleaseError>,
    },
    /// Content variant action `index` of an actions request cannot be carried
    /// out (404, 409 or 400 by kind).
    #[error("variant action {index}: {kind}")]
    Variant {
        /// The action's position in the request (0-based).
        index: usize,
        /// Why.
        kind: Box<VariantError>,
    },
    /// The GROQ selection of mutation `index` (a delete or patch by query)
    /// does not compile or evaluate: the client's query (400).
    #[error("mutation {index}: {error}")]
    Selection {
        /// The mutation's position in the request (0-based).
        index: usize,
        /// The selection's GROQ query, as sent (error offsets index it).
        query: String,
        /// What the query engine reported.
        error: Box<liberty_groq::Error>,
    },
    /// The transaction would write something the store cannot hold (400).
    #[error(transparent)]
    Invalid(#[from] InvalidWrite),
    /// The caller's write grants do not allow this commit or one of its
    /// planned document writes (403 `mutationError` with an
    /// `insufficientPermissionsError` item).
    #[error("{reason}")]
    PermissionDenied {
        /// The document whose write was refused, when a specific write failed.
        id: Option<DocumentId>,
        /// The missing permission (`create`, `update` or `editHistory`).
        permission: Option<Permission>,
        /// The action that asked for the missing `editHistory` (its `purge`),
        /// when the commit is an actions request.
        index: Option<usize>,
        /// Human-readable denial reason rendered into the error item.
        reason: String,
    },
    /// The write path understands this commit kind, but its planner is built
    /// in a later M5 task (501 Not Implemented).
    #[error("{0} is not implemented")]
    NotImplemented(&'static str),
    /// The store failed (overload, timeout, outage, a bug): 5xx.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What a transaction would write that the store refuses before the
/// database (W4 brief §1.3.6): each would otherwise fail inside
/// `commit_txn` as a 500, or leave a row the `doc` column cannot read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidWrite {
    /// `transactionId` is longer than
    /// `KeyColumnBounds::MAX_TRANSACTION_ID_BYTES` (a btree key column).
    #[error("transactionId is longer than {limit} bytes")]
    TransactionIdTooLong {
        /// The limit, in bytes.
        limit: usize,
    },
    /// A mutation names a release version id (`versions.<release>.<id>`)
    /// on an API version before they exist (`Policy::ReleaseVersions`).
    #[error("release version ids (versions.*) need API version 2025-02-19 or later")]
    ReleaseVersionsUnsupported,
    /// The documents the transaction reads to plan (named or selected)
    /// and writes pass `WriteLimits::max_commit_bytes`.
    #[error("the transaction reads and writes more than {limit} bytes of documents; split it")]
    TooLarge {
        /// The limit, in bytes.
        limit: usize,
    },
    /// A written document holds U+0000 in a key or a string, which
    /// PostgreSQL's `jsonb` (the `doc` column, the shadow) cannot hold
    /// (audit `pg/body-nul-guard`).
    #[error("document {id}: strings and keys must not contain U+0000")]
    NulCharacter {
        /// The document.
        id: DocumentId,
    },
    /// A write targets a version document belonging to a scheduled release.
    #[error("document {id} belongs to scheduled release `{release}` and cannot be modified")]
    ScheduledReleaseVersion {
        /// The locked version document.
        id: DocumentId,
        /// The scheduled release.
        release: ReleaseId,
    },
    /// A delete targets a document referenced by a scheduled release.
    #[error("document {id} is referenced by scheduled release `{release}` and cannot be deleted")]
    ScheduledReleaseReferenced {
        /// The referenced document.
        id: DocumentId,
        /// The scheduled release.
        release: ReleaseId,
    },
}

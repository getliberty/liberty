//! What a commit asks for: one transaction of mutations, its id, its
//! author and how it runs.

use liberty_core::{ApiVersion, EvaluationMemory, TransactionId};
use liberty_mutate::{
    Action, ArrayKeys, Mutation, MutationDecodeError, ReleaseAction, Target, VariantAction,
    decode_mutations,
};
use liberty_value::Array;

use crate::documents::ReadAccess;
use crate::write::{CommitMode, WriteGrants};

/// One transaction to commit into a dataset.
#[derive(Debug)]
pub struct CommitRequest {
    /// The idempotency key and every written document's new `_rev`
    /// (client-given `transactionId`, or a server uuid).
    pub txn: TransactionId,
    /// Who commits it (`txn_log.author`).
    pub author: Author,
    /// The writes.
    pub body: CommitBody,
    /// Whether it writes (`dryRun`).
    pub mode: CommitMode,
    /// `autoGenerateArrayKeys`.
    pub array_keys: ArrayKeys,
    /// The request's API version: whether release version ids exist
    /// (`Policy::ReleaseVersions`) and the GROQ dialect of selections.
    pub api_version: ApiVersion,
    /// The query memory one selection's evaluation may use.
    pub selection_memory: EvaluationMemory,
    /// Compiled per-document write grants enforced before `commit_txn`
    /// (M5 Task G2b; human review: auth).
    pub write_grants: WriteGrants,
    /// Read visibility applied to query selections (`patch`/`delete` by query;
    /// M5 Task G2b; human review: auth).
    pub selection_access: ReadAccess,
}

/// The writes of one transaction, as the endpoint received them.
#[derive(Debug)]
pub enum CommitBody {
    /// `/data/mutate`: applied in order.
    Mutations(MutationBatch),
    /// `/data/actions`: expanded in order into mutations over whole
    /// document families, which the commit locks and re-checks.
    Actions(ActionBatch),
    /// `/data/actions` release actions (`sanity.action.release.*`; M5-R2).
    Release(ReleaseBatch),
    /// `/data/actions` content variant actions (`sanity.action.variant.*`,
    /// `sanity.action.document.variant.*`; M5-V2).
    Variant(VariantBatch),
}

impl CommitBody {
    /// Whether a mutation selects its documents by query: the commit reads
    /// a snapshot of the read pool (actions never select).
    pub fn selects_by_query(&self) -> bool {
        match self {
            Self::Mutations(batch) => batch.selects_by_query(),
            Self::Actions(_) | Self::Release(_) | Self::Variant(_) => false,
        }
    }
}

/// The document actions of one `/data/actions` request, in request order.
/// The log records the mutations they expand to, written by
/// `liberty_mutate`'s one mutation writer.
#[derive(Debug)]
pub struct ActionBatch {
    actions: Vec<Action>,
}

impl ActionBatch {
    /// The batch of `actions`.
    pub fn new(actions: Vec<Action>) -> Self {
        Self { actions }
    }

    /// The actions, in request order.
    pub fn actions(&self) -> &[Action] {
        &self.actions
    }
}

/// The content release actions of one `/data/actions` request, in request
/// order (`sanity.action.release.*`; M5-R2).
#[derive(Debug)]
pub struct ReleaseBatch {
    actions: Vec<ReleaseAction>,
}

impl ReleaseBatch {
    /// The batch of release `actions`.
    pub fn new(actions: Vec<ReleaseAction>) -> Self {
        Self { actions }
    }

    /// The release actions, in request order.
    pub fn actions(&self) -> &[ReleaseAction] {
        &self.actions
    }
}

/// The content variant actions of one `/data/actions` request, in request
/// order (`sanity.action.variant.*`, `sanity.action.document.variant.*`;
/// M5-V2).
#[derive(Debug)]
pub struct VariantBatch {
    actions: Vec<VariantAction>,
}

impl VariantBatch {
    /// The batch of variant `actions`.
    pub fn new(actions: Vec<VariantAction>) -> Self {
        Self { actions }
    }

    /// The variant actions, in request order.
    pub fn actions(&self) -> &[VariantAction] {
        &self.actions
    }
}

/// The mutations of one `/data/mutate` request, decoded, together with the
/// objects they were decoded from: the log records the transaction's
/// mutations as JSON (`txn_log.mutations`), and the typed form has no
/// writer back to JSON. Built only by [`MutationBatch::decode`], so the
/// two always agree.
#[derive(Debug)]
pub struct MutationBatch {
    decoded: Vec<Mutation>,
    wire: Array,
}

impl MutationBatch {
    /// Decodes the request's `mutations` array
    /// ([`liberty_mutate::decode_mutations`], O(size)) and keeps `items`
    /// (an O(1) handle).
    pub fn decode(items: Array) -> Result<Self, MutationDecodeError> {
        let decoded = decode_mutations(&items)?;
        Ok(Self {
            decoded,
            wire: items,
        })
    }

    /// The typed mutations, in request order.
    pub fn mutations(&self) -> &[Mutation] {
        &self.decoded
    }

    /// Whether any mutation selects its documents by query (a delete or
    /// patch with `query`): its commit reads a snapshot of the read pool.
    pub fn selects_by_query(&self) -> bool {
        self.decoded.iter().any(|mutation| match mutation {
            Mutation::Delete(delete) => matches!(delete.target, Target::Query { .. }),
            Mutation::Patch(patch) => matches!(patch.target(), Target::Query { .. }),
            Mutation::Create(_) | Mutation::CreateOrReplace(_) | Mutation::CreateIfNotExists(_) => {
                false
            }
        })
    }

    /// The mutation objects as the request sent them, in the same order.
    pub(crate) fn wire(&self) -> &Array {
        &self.wire
    }
}

/// The user a transaction is recorded under (`txn_log.author`, the
/// `author` of history and listener events).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author(String);

impl Author {
    /// The author with user id `id`.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The user id.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

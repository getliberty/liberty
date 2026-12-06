//! What every attempt of one commit plans from: the request's writes, what
//! the read step fetches for them (the ids mutations name, or the families
//! actions touch) and whether any selects by query.

use std::collections::BTreeSet;
use std::sync::Arc;

use liberty_core::{
    ApiVersion, DocumentId, DocumentVariant, EvaluationMemory, KeyColumnBounds, Policy,
    TransactionId, WriteLimits,
};
use liberty_mutate::{
    Action, ActionErrorKind, ArrayKeys, Mutation, NewId, Target, action_families,
};

use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::write::commit::budget::CommitBytes;
use crate::write::commit::read::{Read, ReadSet};
use crate::write::plan::PlanInput;
use crate::write::{
    Author, CommitBody, CommitError, CommitMode, CommitRequest, InvalidWrite, WriteGrants,
};

/// What every attempt of one commit plans from.
#[derive(Clone)]
pub(super) struct Attempt {
    pub(super) body: Arc<CommitBody>,
    /// Sorted and distinct: the ids the request names (`ReadSet::ids`).
    reads: Arc<[String]>,
    /// Sorted and distinct: the base ids of the families the actions
    /// touch (`ReadSet::families`); empty for mutations.
    families: Arc<[String]>,
    pub(super) txn: TransactionId,
    pub(super) array_keys: ArrayKeys,
    pub(super) api_version: ApiVersion,
    pub(super) selection_memory: EvaluationMemory,
    pub(super) write_grants: WriteGrants,
    pub(super) selection_access: ReadAccess,
    /// Who selects: `identity()` in a query selection.
    pub(super) selector: Arc<str>,
}

impl Attempt {
    /// The attempt of `req`, with its author and mode; refuses a
    /// `transactionId` the store cannot hold before any I/O.
    pub(super) fn of(req: CommitRequest) -> Result<(Self, Author, CommitMode), CommitError> {
        if req.txn.as_str().len() > KeyColumnBounds::MAX_TRANSACTION_ID_BYTES {
            return Err(InvalidWrite::TransactionIdTooLong {
                limit: KeyColumnBounds::MAX_TRANSACTION_ID_BYTES,
            }
            .into());
        }
        let CommitRequest {
            txn,
            author,
            body,
            mode,
            array_keys,
            api_version,
            selection_memory,
            write_grants,
            selection_access,
        } = req;
        let (reads, families) = match &body {
            CommitBody::Mutations(batch) => {
                if !Policy::ReleaseVersions.applies(api_version) {
                    refuse_release_versions(batch.mutations())?;
                }
                (named_ids(batch.mutations()), Arc::from([]))
            }
            CommitBody::Actions(batch) => {
                if !Policy::ReleaseVersions.applies(api_version) {
                    refuse_version_ids(batch.actions())?;
                }
                let families = action_families(batch.actions())
                    .into_iter()
                    .map(|family| family.base().to_owned())
                    .collect();
                (action_ids(batch.actions()), families)
            }
            // M5-R2 populates the release read set and family locks when its
            // planner replaces the F1 placeholder.
            CommitBody::Release(_) => (Arc::from([]), Arc::from([])),
            CommitBody::Variant(batch) => {
                let crate::write::plan::VariantReadSet { reads, families } =
                    crate::write::plan::variant_read_set(batch)?;
                (reads, families)
            }
        };
        let attempt = Self {
            body: Arc::new(body),
            reads,
            families,
            txn,
            array_keys,
            api_version,
            selection_memory,
            write_grants,
            selection_access,
            selector: Arc::from(author.as_str()),
        };
        Ok((attempt, author, mode))
    }

    /// What the read step fetches.
    pub(super) fn read_set(&self) -> ReadSet<'_> {
        ReadSet {
            ids: &self.reads,
            families: &self.families,
        }
    }

    /// Whether the attempt locks families (an actions request).
    pub(super) fn locks_families(&self) -> bool {
        !self.families.is_empty()
    }

    pub(super) fn input<'a>(
        &'a self,
        read: Read,
        budget: CommitBytes,
        limits: &'a WriteLimits,
    ) -> PlanInput<'a> {
        PlanInput {
            body: &self.body,
            families: &self.families,
            txn: &self.txn,
            rows: read.rows,
            members: read.members,
            budget,
            array_keys: self.array_keys,
            limits,
            write_grants: &self.write_grants,
            selection_access: &self.selection_access,
        }
    }
}

/// Every document id the mutations name, sorted and distinct (the read
/// step's `$3`). Query targets and generated ids name none.
fn named_ids(mutations: &[Mutation]) -> Arc<[String]> {
    let mut ids = BTreeSet::new();
    for mutation in mutations {
        let id = match mutation {
            Mutation::Create(doc) => match doc.id() {
                NewId::Given(id) => Some(id),
                NewId::Prefix(_) | NewId::Generated => None,
            },
            Mutation::CreateOrReplace(doc) | Mutation::CreateIfNotExists(doc) => Some(doc.id()),
            Mutation::Delete(delete) => target_id(&delete.target),
            Mutation::Patch(patch) => target_id(patch.target()),
        };
        if let Some(id) = id {
            ids.insert(id.to_string());
        }
    }
    ids.into_iter().collect()
}

/// Before `Policy::ReleaseVersions`, release version ids do not exist: a
/// mutation that names one (given, as a create's prefix, or as its target)
/// is the client's error (review A8). Query selections are not checked:
/// they read the dataset as it is.
fn refuse_release_versions(mutations: &[Mutation]) -> Result<(), CommitError> {
    for mutation in mutations {
        let variant = match mutation {
            Mutation::Create(doc) => match doc.id() {
                NewId::Given(id) => id.variant().clone(),
                NewId::Prefix(prefix) => DocumentId::prefix_variant(prefix).map_err(|error| {
                    tracing::error!(%error, %prefix, "a checked id prefix no longer parses");
                    StoreError::Invariant("a create's id prefix was checked")
                })?,
                NewId::Generated => DocumentVariant::Published,
            },
            Mutation::CreateOrReplace(doc) | Mutation::CreateIfNotExists(doc) => {
                doc.id().variant().clone()
            }
            Mutation::Delete(delete) => target_variant(&delete.target),
            Mutation::Patch(patch) => target_variant(patch.target()),
        };
        if let DocumentVariant::Version(_) = variant {
            return Err(InvalidWrite::ReleaseVersionsUnsupported.into());
        }
    }
    Ok(())
}

/// Every document id the actions name, sorted and distinct (the read
/// step's `$3`): the only documents expansion reads a body of; the other
/// members of their families are listed by id and `_rev` only.
fn action_ids(actions: &[Action]) -> Arc<[String]> {
    let mut ids = BTreeSet::new();
    for action in actions {
        action.for_each_id(|id| {
            ids.insert(id.to_string());
        });
    }
    ids.into_iter().collect()
}

/// [`refuse_release_versions`] for the ids actions name: the first action
/// naming one is refused at its index.
fn refuse_version_ids(actions: &[Action]) -> Result<(), CommitError> {
    for (index, action) in actions.iter().enumerate() {
        let mut version = None;
        action.for_each_id(|id| {
            if version.is_none() && matches!(id.variant(), DocumentVariant::Version(_)) {
                version = Some(id.clone());
            }
        });
        if let Some(id) = version {
            return Err(CommitError::Action {
                index,
                kind: Box::new(ActionErrorKind::ReleaseVersionsUnsupported { id }),
            });
        }
    }
    Ok(())
}

fn target_variant(target: &Target) -> DocumentVariant {
    target_id(target).map_or(DocumentVariant::Published, |id| id.variant().clone())
}

fn target_id(target: &Target) -> Option<&DocumentId> {
    match target {
        Target::Id(id) => Some(id),
        Target::Query { .. } => None,
    }
}

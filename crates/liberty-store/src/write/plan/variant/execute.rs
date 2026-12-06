//! Expanding a [`VariantBatch`] in request order over an in-batch overlay
//! so later actions see earlier writes, then planning via `plan_transaction`.

use std::collections::HashMap;

use liberty_core::{DocumentId, Rev, Timestamp};
use liberty_mutate::{
    Mutation, MutationError, MutationErrorKind, NewId, Semantics, StoredDocument, Target,
    TxnContext, TxnError, TxnPlan, TxnSource, TxnView, VariantError, VariantPlanError, apply,
    plan_transaction, plan_variant,
};
use liberty_value::{Object, Value};

use crate::error::StoreError;
use crate::write::plan::executed::serialize_logged_mutations;
use crate::write::plan::select::SelectFault;
use crate::write::plan::source::CommitSource;
use crate::write::{CommitError, VariantBatch};

/// Plans `batch` in request order over `source` and serializes the expanded
/// mutations for `txn_log.mutations`.
///
/// Cost: O(actions + document bytes + patch work).
pub(in crate::write::plan) fn plan_variant_batch(
    batch: &VariantBatch,
    source: &mut CommitSource,
    context: &mut TxnContext<'_>,
) -> Result<(TxnPlan<'static>, String), CommitError> {
    let txn_rev = Rev::from(context.transaction.clone());
    let mut mutations = Vec::with_capacity(batch.actions().len());
    let mut ends = Vec::with_capacity(batch.actions().len());
    {
        let mut overlay = VariantOverlay::new(source, txn_rev, context.now, context.semantics);
        for (index, action) in batch.actions().iter().enumerate() {
            let emitted = plan_variant(action, &mut overlay).map_err(|err| match err {
                VariantPlanError::Variant(kind) => variant_err(index, kind),
                VariantPlanError::Source(fault) => fault.into_commit_error(),
            })?;
            for mutation in emitted {
                overlay.apply_mutation(&mutation, index)?;
                mutations.push(mutation);
            }
            ends.push(mutations.len());
        }
    }
    let plan =
        plan_transaction(&mutations, source, context).map_err(|err| map_txn_error(err, &ends))?;
    let logged = serialize_logged_mutations(&mutations)?;
    Ok((plan.into_owned(), logged))
}

/// Read-your-own-writes overlay over `CommitSource` for multi-action variant
/// batches: mutations produced by earlier actions are visible to later ones.
struct VariantOverlay<'a> {
    base: &'a mut CommitSource,
    writes: HashMap<DocumentId, Option<StoredDocument>>,
    txn_rev: Rev,
    now: Timestamp,
    semantics: Semantics,
}

impl<'a> VariantOverlay<'a> {
    fn new(base: &'a mut CommitSource, txn_rev: Rev, now: Timestamp, semantics: Semantics) -> Self {
        Self {
            base,
            writes: HashMap::new(),
            txn_rev,
            now,
            semantics,
        }
    }

    fn stored(&self, body: Value) -> StoredDocument {
        StoredDocument {
            rev: self.txn_rev.clone(),
            updated_at: self.now,
            body,
        }
    }

    fn apply_mutation(
        &mut self,
        mutation: &Mutation,
        action_index: usize,
    ) -> Result<(), CommitError> {
        match mutation {
            Mutation::Create(doc) => match doc.id() {
                NewId::Given(id) => {
                    self.writes
                        .insert(id.clone(), Some(self.stored(doc.body().clone())));
                }
                NewId::Prefix(_) | NewId::Generated => {
                    return Err(
                        StoreError::Invariant("variant creates always name a document").into(),
                    );
                }
            },
            Mutation::CreateOrReplace(doc) => {
                self.writes
                    .insert(doc.id().clone(), Some(self.stored(doc.body().clone())));
            }
            Mutation::CreateIfNotExists(doc) => {
                if self
                    .document(doc.id())
                    .map_err(SelectFault::into_commit_error)?
                    .is_none()
                {
                    self.writes
                        .insert(doc.id().clone(), Some(self.stored(doc.body().clone())));
                }
            }
            Mutation::Patch(patch) => self.apply_patch(patch, action_index)?,
            Mutation::Delete(delete) => {
                let Target::Id(id) = &delete.target else {
                    return Err(StoreError::Invariant("variant deletes always target an id").into());
                };
                self.writes.insert(id.clone(), None);
            }
        }
        Ok(())
    }

    fn apply_patch(
        &mut self,
        patch: &liberty_mutate::CompiledPatch,
        action_index: usize,
    ) -> Result<(), CommitError> {
        let Target::Id(id) = patch.target() else {
            return Err(StoreError::Invariant("variant patches always target an id").into());
        };
        let Some(current) = self.document(id).map_err(SelectFault::into_commit_error)? else {
            return Err(variant_err(
                action_index,
                VariantError::NotFound { id: id.clone() },
            ));
        };
        let next = apply(current.body, patch, self.semantics)
            .map_err(|err| variant_err(action_index, VariantError::Patch(err)))?;
        self.writes.insert(id.clone(), Some(self.stored(next)));
        Ok(())
    }
}

impl TxnSource for VariantOverlay<'_> {
    type Error = SelectFault;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        if let Some(entry) = self.writes.get(id) {
            return Ok(entry.clone());
        }
        self.base.document(id)
    }

    fn select(
        &mut self,
        query: &str,
        params: &Object,
        view: &TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        self.base.select(query, params, view, limit)
    }
}

fn map_txn_error(err: TxnError<SelectFault>, ends: &[usize]) -> CommitError {
    match err {
        TxnError::Source { error, .. } => error.into_commit_error(),
        TxnError::Mutation(error) => {
            let MutationError { index, id, kind } = *error;
            let action_index = ends.partition_point(|&end| end <= index);
            match kind {
                MutationErrorKind::AlreadyExists => match id {
                    Some(id) => variant_err(action_index, VariantError::AlreadyExists { id }),
                    None => StoreError::Invariant("variant AlreadyExists without id").into(),
                },
                MutationErrorKind::RevisionMismatch(mismatch) => match id {
                    Some(id) => variant_err(
                        action_index,
                        VariantError::RevisionMismatch { id, mismatch },
                    ),
                    None => StoreError::Invariant("variant RevisionMismatch without id").into(),
                },
                MutationErrorKind::NotFound => match id {
                    Some(id) => variant_err(action_index, VariantError::NotFound { id }),
                    None => StoreError::Invariant("variant NotFound without id").into(),
                },
                MutationErrorKind::InvalidDocument(invalid) => {
                    variant_err(action_index, VariantError::InvalidDocument(invalid))
                }
                MutationErrorKind::Patch(patch) => {
                    variant_err(action_index, VariantError::Patch(patch))
                }
            }
        }
    }
}

fn variant_err(index: usize, kind: VariantError) -> CommitError {
    CommitError::Variant {
        index,
        kind: Box::new(kind),
    }
}

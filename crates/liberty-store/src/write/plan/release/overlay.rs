//! In-memory document overlay across actions within a single multi-action
//! `ReleaseBatch`: lets later actions in the same batch (e.g.
//! `[Create(r1), Schedule(r1)]`, `[Create(r1), Create(r1)]`, or
//! `[Schedule(r1), Unschedule(r1)]`) observe earlier actions' writes without
//! mutating the pre-commit DB snapshot used by the final `plan_transaction`.

use std::collections::HashMap;

use liberty_core::{DocumentId, DocumentVariant, ReleaseId, Rev, Timestamp, TransactionId};
use liberty_mutate::{
    ArrayKeys, Mutation, Semantics, StoredDocument, TxnContext, TxnError, TxnSource, TxnView,
    plan_transaction,
};
use liberty_value::{Object, Value};

use crate::error::StoreError;
use crate::write::CommitError;
use crate::write::plan::ids::RandomIds;

#[derive(Clone, Copy)]
pub(super) struct OverlayCtx<'a> {
    pub(super) txn: &'a TransactionId,
    pub(super) now: Timestamp,
    pub(super) array_keys: ArrayKeys,
    pub(super) max_selected: usize,
}

/// Overlay over the pre-commit snapshot `base` for multi-action release
/// batches. Stays empty (zero allocations) for single-action batches.
pub(super) struct ReleaseOverlay<'a> {
    base: &'a HashMap<DocumentId, StoredDocument>,
    docs: HashMap<DocumentId, Option<StoredDocument>>,
}

impl<'a> ReleaseOverlay<'a> {
    pub(super) fn new(base: &'a HashMap<DocumentId, StoredDocument>) -> Self {
        Self {
            base,
            docs: HashMap::new(),
        }
    }

    pub(super) fn get(&self, id: &DocumentId) -> Option<&StoredDocument> {
        match self.docs.get(id) {
            Some(entry) => entry.as_ref(),
            None => self.base.get(id),
        }
    }

    /// Applies one action's `mutations` onto the in-memory overlay and updates
    /// `versions_by_release` / `published_by_release` so subsequent actions in
    /// the same batch see up-to-date release, version, and published docs.
    pub(super) fn apply_action_mutations(
        &mut self,
        mutations: &[Mutation],
        ctx: OverlayCtx<'_>,
        versions_by_release: &mut HashMap<ReleaseId, Vec<StoredDocument>>,
        published_by_release: &mut HashMap<ReleaseId, Vec<StoredDocument>>,
    ) -> Result<(), CommitError> {
        if mutations.is_empty() {
            return Ok(());
        }
        let mut ids = RandomIds;
        let mut context = TxnContext {
            transaction: ctx.txn,
            now: ctx.now,
            semantics: Semantics::ContentLake,
            array_keys: ctx.array_keys,
            max_selected: ctx.max_selected,
            ids: &mut ids,
        };
        let plan = plan_transaction(mutations, self, &mut context)
            .map_err(|error| match error {
                TxnError::Mutation(m) => CommitError::Mutation(m),
                TxnError::Source { error, .. } => CommitError::Store(error),
            })?
            .into_owned();
        for write in plan.writes() {
            let next = match write.after {
                Some(body) => Some(stored_from_body(body, ctx.now)?),
                None => None,
            };
            update_release_slices(
                write.id,
                next.as_ref(),
                versions_by_release,
                published_by_release,
            );
            self.docs.insert(write.id.clone(), next);
        }
        Ok(())
    }
}

impl TxnSource for ReleaseOverlay<'_> {
    type Error = StoreError;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        Ok(self.get(id).cloned())
    }

    fn select(
        &mut self,
        _query: &str,
        _params: &Object,
        _view: &TxnView<'_>,
        _limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        Err(StoreError::Invariant(
            "release action mutations never select by query",
        ))
    }
}

fn stored_from_body(body: &Value, now: Timestamp) -> Result<StoredDocument, StoreError> {
    let rev_str = body
        .get("_rev")
        .and_then(Value::as_str)
        .ok_or(StoreError::Invariant(
            "planned release write missing `_rev`",
        ))?;
    let rev: Rev = rev_str.parse().map_err(|error| {
        tracing::error!(%error, "planned release write `_rev` failed validation");
        StoreError::Invariant("planned release write `_rev` failed validation")
    })?;
    Ok(StoredDocument {
        rev,
        updated_at: now,
        body: body.clone(),
    })
}

fn update_release_slices(
    id: &DocumentId,
    next: Option<&StoredDocument>,
    versions_by_release: &mut HashMap<ReleaseId, Vec<StoredDocument>>,
    published_by_release: &mut HashMap<ReleaseId, Vec<StoredDocument>>,
) {
    let id_str = id.to_string();
    match id.variant() {
        DocumentVariant::Version(rel) => {
            let list = versions_by_release.entry(rel.clone()).or_default();
            upsert_or_remove_by_id(list, &id_str, next);
        }
        DocumentVariant::Published => {
            for list in published_by_release.values_mut() {
                upsert_or_remove_by_id(list, &id_str, next);
            }
        }
        DocumentVariant::Draft => {}
    }
}

fn upsert_or_remove_by_id(
    list: &mut Vec<StoredDocument>,
    id_str: &str,
    next: Option<&StoredDocument>,
) {
    list.retain(|doc| doc.body.get("_id").and_then(Value::as_str) != Some(id_str));
    if let Some(doc) = next {
        list.push(doc.clone());
    }
}

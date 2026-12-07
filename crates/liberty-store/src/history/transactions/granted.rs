//! Materialize transaction documents for body-dependent read grants.
//! One pass over the effects and ids, one indexed rollback statement per
//! bounded batch of candidates. Retain the output plus at most one batch
//! of reconstructed bodies, independent of transaction width.

use std::sync::Arc;

use liberty_core::TransactionId;
use liberty_value::Value;

use super::sanitize::{Mutations, before_from_revert, sanitized_create, sanitized_delete};
use super::select::{Candidate, HistoryDocument, HistoryTransaction, Selection, StoredTransaction};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::documents_after;
use crate::pool::TrackedPool;

/// Bound transient document memory even for very wide transactions.
const BATCH: usize = 16;

impl<'a> Candidate<'a> {
    /// Evaluate both sides. A grant transition must never emit a raw
    /// mutation or patch containing the hidden side of the change.
    fn visible(
        self,
        access: &ReadAccess,
        txn: &TransactionId,
        after: Option<&Value>,
        mutations: Option<&mut Mutations<'a>>,
    ) -> Result<Option<HistoryDocument>, StoreError> {
        let id = self.text;
        let before = before_from_revert(id, after, self.effects, txn)?;
        let allowed = |body: Option<&Value>| {
            body.map_or(Ok(false), |doc| access.allows_stored_value(id, doc))
        };
        let effects = match (
            before.as_ref(),
            allowed(before.as_ref())?,
            after,
            allowed(after)?,
        ) {
            (_, false, _, false) => return Ok(None),
            (Some(_), false, Some(doc), true) => sanitized_create(id, doc, mutations)?,
            (Some(doc), true, Some(_), false) => sanitized_delete(id, doc, mutations)?,
            _ => {
                if let Some(ops) = mutations {
                    ops.retain(id);
                }
                Arc::from(self.effects)
            }
        };
        Ok(Some(HistoryDocument {
            id: self.id,
            effects,
        }))
    }
}

impl Selection {
    pub(super) async fn shape_with_grant(
        &self,
        pool: &TrackedPool,
        ds: i32,
        stored: StoredTransaction,
    ) -> Result<Option<HistoryTransaction>, StoreError> {
        let mut documents = Vec::new();
        let mut ops = stored.mutations.as_deref().map(Mutations::new);
        let mut candidates = stored.candidates(|id| self.candidate_keeps(id))?;
        loop {
            let batch = candidates
                .by_ref()
                .take(BATCH)
                .collect::<Result<Vec<_>, _>>()?;
            if batch.is_empty() {
                break;
            }
            let ids = batch.iter().map(|doc| &doc.id).collect::<Vec<_>>();
            let bodies = documents_after(pool, ds, &ids, stored.seq, &stored.txn).await?;
            for (doc, after) in batch.into_iter().zip(bodies) {
                if let Some(visible) =
                    doc.visible(self.access(), &stored.txn, after.as_ref(), ops.as_mut())?
                {
                    documents.push(visible);
                }
            }
        }
        drop(candidates);
        if documents.is_empty() {
            return Ok(None);
        }
        let mutations = ops.map(Mutations::finish).transpose()?;
        Ok(Some(stored.listed(documents, mutations)))
    }
}

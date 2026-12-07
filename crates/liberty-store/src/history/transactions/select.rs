//! Which transactions a transactions read lists and what each line holds: the request, the transaction as listed, and
//! the pure shaping of a stored transaction for a caller.

use std::collections::HashSet;
use std::num::NonZeroU64;
use std::sync::Arc;

use liberty_core::{DocumentId, Timestamp, TransactionId};

use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::{Seq, effects_by_document, invalid, mutations_naming};

/// A read of the sequenced log for the history transactions endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionsRequest {
    /// Only transactions that wrote one of these ids; `None`: every
    /// transaction.
    pub ids: Option<Vec<DocumentId>>,
    /// List only the requested ids' documents of each transaction
    /// (`includeIdentifiedDocumentsOnly`).
    pub identified_only: bool,
    /// Only transactions by one of these user ids.
    pub authors: Option<Vec<String>>,
    /// The first log position listed, inclusive (`fromTransaction`).
    pub from: Option<Seq>,
    /// The last log position listed, inclusive (`toTransaction`).
    pub to: Option<Seq>,
    /// Only transactions committed at or after this instant.
    pub from_time: Option<Timestamp>,
    /// Only transactions committed at or before this instant.
    pub to_time: Option<Timestamp>,
    /// Newest first.
    pub reverse: bool,
    /// At most this many transactions; `None`: every one.
    pub limit: Option<NonZeroU64>,
    /// Include the executed mutations (`excludeMutations=false`).
    pub mutations: bool,
}

/// One listed transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryTransaction {
    /// Its log position.
    pub seq: Seq,
    /// Its id.
    pub txn: TransactionId,
    /// When it committed.
    pub committed_at: Timestamp,
    /// Who committed it (`None`: an import without an author).
    pub author: Option<String>,
    /// The documents listed, in id order, each with its effects.
    pub documents: Vec<HistoryDocument>,
    /// The executed mutations naming a listed document, as stored JSON
    /// text (an array), when the request asked for them.
    pub mutations: Option<Arc<str>>,
}

/// One document of a listed transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryDocument {
    /// The document.
    pub id: DocumentId,
    /// Its effects, `{"apply":[…],"revert":[…]}` (mendoza), as stored JSON
    /// text.
    pub effects: Arc<str>,
}

/// A transaction as the log stores it (`payload.sql`).
pub(super) struct StoredTransaction {
    pub(super) seq: Seq,
    pub(super) txn: TransactionId,
    pub(super) committed_at: Timestamp,
    pub(super) author: Option<String>,
    pub(super) doc_ids: Vec<String>,
    pub(super) effects: String,
    pub(super) mutations: Option<String>,
}

/// Which documents of a transaction a caller is shown.
pub(super) struct Selection {
    /// The requested ids, when only those are listed.
    identified: Option<HashSet<String>>,
    access: ReadAccess,
}

impl Selection {
    pub(super) fn new(request: &TransactionsRequest, access: ReadAccess) -> Self {
        let identified = match (&request.ids, request.identified_only) {
            (Some(ids), true) => Some(ids.iter().map(ToString::to_string).collect()),
            _ => None,
        };
        Self { identified, access }
    }

    /// Whether [`Self::keeps`] accepts every id without inspecting bodies.
    fn shows_everything(&self) -> bool {
        self.identified.is_none() && matches!(&self.access, ReadAccess::All)
    }

    pub(super) fn access(&self) -> &ReadAccess {
        &self.access
    }

    pub(super) fn candidate_keeps(&self, id: &str) -> bool {
        self.access.may_allow_id(id) && self.identified.as_ref().is_none_or(|ids| ids.contains(id))
    }

    fn keeps(&self, id: &str) -> bool {
        self.access.allows(id) && self.identified.as_ref().is_none_or(|ids| ids.contains(id))
    }

    /// `stored` as this caller sees it; `None` when it shows none of its
    /// documents. O(stored text).
    pub(super) fn shape(
        &self,
        stored: StoredTransaction,
    ) -> Result<Option<HistoryTransaction>, StoreError> {
        let keep = |id: &str| self.keeps(id);
        let mut documents = Vec::with_capacity(stored.doc_ids.len());
        for candidate in stored.candidates(keep)? {
            let doc = candidate?;
            documents.push(HistoryDocument {
                id: doc.id,
                effects: Arc::from(doc.effects),
            });
        }
        if documents.is_empty() {
            return Ok(None);
        }
        // Every mutation passes through only when the caller is shown every
        // document: a no-op mutation (`createIfNotExists` of an existing
        // document, a `delete` of a missing one) names an id that is not in
        // `doc_ids`, so counting the written documents is not enough.
        let mutations = match stored.mutations.as_deref() {
            Some(text) if self.shows_everything() => Some(Arc::from(text)),
            Some(text) => Some(mutations_naming(text, keep)?),
            None => None,
        };
        Ok(Some(stored.listed(documents, mutations)))
    }
}

/// One written document with its raw effects still borrowed from the log.
pub(super) struct Candidate<'a> {
    pub(super) text: &'a str,
    pub(super) id: DocumentId,
    pub(super) effects: &'a str,
}

impl StoredTransaction {
    /// Index effects once and validate only the caller's candidate ids.
    pub(super) fn candidates<'a>(
        &'a self,
        keep: impl Fn(&str) -> bool + 'a,
    ) -> Result<impl Iterator<Item = Result<Candidate<'a>, StoreError>> + 'a, StoreError> {
        let effects = effects_by_document(&self.effects)?;
        Ok(self
            .doc_ids
            .iter()
            .filter(move |id| keep(id))
            .map(move |text| {
                let raw = effects.get(text.as_str()).ok_or_else(|| {
                    invalid("txn_log.effects", text, "no effects for a written document")
                })?;
                let id = text
                    .parse()
                    .map_err(|e| invalid("txn_index.doc_ids", text, e))?;
                Ok(Candidate {
                    text,
                    id,
                    effects: raw.get(),
                })
            }))
    }

    pub(super) fn listed(
        self,
        documents: Vec<HistoryDocument>,
        mutations: Option<Arc<str>>,
    ) -> HistoryTransaction {
        HistoryTransaction {
            seq: self.seq,
            txn: self.txn,
            committed_at: self.committed_at,
            author: self.author,
            documents,
            mutations,
        }
    }
}

#[cfg(test)]
mod tests;

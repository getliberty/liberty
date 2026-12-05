//! A dataset in memory for action tests: the transaction tests' `Memory`
//! source plus family listings. A request is expanded, then planned and
//! committed by the transaction engine, as the store does; the ids each
//! expansion read are recorded.

use liberty_core::{DocumentId, Rev};
use liberty_mutate::{
    Action, ActionError, ActionErrorKind, ActionSource, DeleteHistory, Document, DocumentFamily,
    Expansion, PatchOp, Semantics, StoredDocument, TxnContext, TxnSource, TxnView,
    decode_patch_ops, expand_actions, plan_transaction,
};
use liberty_value::Object;
use serde_json::{Value, json};

use crate::fixtures;
use crate::transaction::memory::{
    Memory, NOW_TEXT, Sequence, Settings, UnsupportedQuery, now, txn,
};

/// The error of a failed request.
pub(crate) type Failure = ActionError<UnsupportedQuery>;

#[derive(Debug, Default, Clone)]
pub(crate) struct Lake {
    memory: Memory,
    /// The ids the last expansion read, in order.
    pub(crate) reads: Vec<String>,
    /// How many family listings the last expansion asked for.
    pub(crate) listings: usize,
    /// The ids the last request wrote (created, changed or deleted).
    pub(crate) written: Vec<String>,
    txns: u32,
}

impl Lake {
    pub(crate) fn new(docs: &[Value]) -> Self {
        Self {
            memory: Memory::with(docs),
            ..Self::default()
        }
    }

    /// Expands `actions` as one transaction, then plans and commits it; a
    /// failed request changes nothing. An error planning reports the
    /// action that produced the failing mutation.
    pub(crate) fn act(&mut self, actions: &[Action]) -> Result<Expansion, Failure> {
        self.txns += 1;
        let txn = txn(&format!("txn{}", self.txns));
        let (mut ids, settings) = (Sequence::default(), Settings::default());
        let mut ctx = TxnContext {
            transaction: &txn,
            now: now(),
            semantics: Semantics::ContentLake,
            array_keys: settings.array_keys,
            max_selected: settings.max_selected,
            ids: &mut ids,
        };
        self.reads.clear();
        self.listings = 0;
        let expansion = expand_actions(actions, self, &ctx)?;
        let mut committed = self.memory.clone();
        let plan = plan_transaction(expansion.mutations(), &mut committed, &mut ctx)
            .map_err(|error| expansion.plan_error(error))?;
        self.written = plan.writes().map(|write| write.id.to_string()).collect();
        committed.commit(&plan, &txn);
        self.memory.docs = committed.docs;
        Ok(expansion)
    }

    /// The document as stored, with `_updatedAt` (the transaction time
    /// on every document the request wrote) but without `_rev` and
    /// `_createdAt`, which [`Self::rev`] and [`Self::stamped`] show.
    pub(crate) fn doc(&self, id: &str) -> Option<Value> {
        let mut doc = fixtures::json(&self.memory.docs.get(id)?.body);
        if let Some(object) = doc.as_object_mut() {
            object.remove("_rev");
            object.remove("_createdAt");
        }
        Some(doc)
    }

    /// A field the engine stamps, as stored.
    pub(crate) fn stamped(&self, id: &str, field: &str) -> Option<Value> {
        let body = &self.memory.docs.get(id)?.body;
        body.get(field).map(fixtures::json)
    }

    pub(crate) fn rev(&self, id: &str) -> Option<String> {
        self.memory.docs.get(id).map(|doc| doc.rev.to_string())
    }

    pub(crate) fn ids(&self) -> Vec<String> {
        self.memory.docs.keys().cloned().collect()
    }

    /// Every document's id and content ([`Self::doc`]).
    pub(crate) fn contents(&self) -> Vec<(String, Value)> {
        let ids = self.memory.docs.keys();
        ids.filter_map(|id| Some((id.clone(), self.doc(id)?)))
            .collect()
    }
}

impl TxnSource for Lake {
    type Error = UnsupportedQuery;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        self.reads.push(id.to_string());
        self.memory.document(id)
    }

    fn select(
        &mut self,
        query: &str,
        params: &Object,
        view: &TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        self.memory.select(query, params, view, limit)
    }
}

impl ActionSource for Lake {
    fn family_members(
        &mut self,
        families: &[DocumentFamily],
    ) -> Result<Vec<DocumentId>, Self::Error> {
        self.listings += 1;
        let ids = self.memory.docs.keys().map(|key| id(key));
        Ok(ids
            .filter(|id| families.iter().any(|family| family.contains(id)))
            .collect())
    }
}

pub(crate) fn id(text: &str) -> DocumentId {
    text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
}

pub(crate) fn rev(text: &str) -> Rev {
    text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
}

/// `doc` as the request wrote it: stamped with the transaction time.
pub(crate) fn written(mut doc: Value) -> Value {
    doc["_updatedAt"] = json!(NOW_TEXT);
    doc
}

pub(crate) fn document(body: &Value) -> Document {
    Document::from_client(fixtures::doc(body)).unwrap_or_else(|e| panic!("{e}"))
}

/// The operations of an action's wire patch (which names no document).
pub(crate) fn ops(body: &Value) -> Vec<PatchOp> {
    decode_patch_ops(&fixtures::doc(body)).unwrap_or_else(|e| panic!("{e}"))
}

pub(crate) fn edit(target: &str, patch: &Value) -> Action {
    Action::Edit {
        target: id(target),
        published: id(target).published(),
        patch: ops(patch),
    }
}

pub(crate) fn publish(source: &str) -> Action {
    Action::Publish {
        source: id(source),
        published: id(source).published(),
        if_source_revision: None,
        if_published_revision: None,
    }
}

pub(crate) fn unpublish(draft: &str) -> Action {
    Action::Unpublish {
        draft: id(draft),
        published: id(draft).published(),
    }
}

pub(crate) fn delete(published: &str, include: &[&str]) -> Action {
    Action::Delete {
        published: id(published),
        include_drafts: include.iter().map(|text| id(text)).collect(),
        history: DeleteHistory::Keep,
    }
}

/// The action index and kind of a failed request.
pub(crate) fn failure(result: Result<Expansion, Failure>) -> (usize, ActionErrorKind) {
    match result {
        Err(ActionError::Item { index, kind }) => (index, kind),
        other => panic!("expected an action error, got {other:?}"),
    }
}

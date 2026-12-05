//! An in-memory [`TxnSource`] for the transaction tests: stored documents
//! by id, and the two query shapes the tests select with, resolved over
//! the stored documents overlaid with the transaction's view.

use std::collections::BTreeMap;

use liberty_core::{DocumentId, Rev, Timestamp, TransactionId};
use liberty_mutate::{
    ArrayKeys, IdGenerator, Mutation, Semantics, StoredDocument, TxnContext, TxnError, TxnPlan,
    TxnSource, TxnView, plan_transaction,
};
use liberty_value::{Object, Str, Value};

use crate::fixtures;

/// The clock every test plans with: 2026-12-05T10:00:00Z.
pub(crate) fn now() -> Timestamp {
    Timestamp::from_micros(1_796_464_800_000_000).unwrap()
}

/// [`now`] as `_createdAt`/`_updatedAt` text.
pub(crate) const NOW_TEXT: &str = "2026-12-05T10:00:00Z";

/// When stored documents were last written: 2020-01-01T00:00:00Z.
fn stored_at() -> Timestamp {
    Timestamp::from_micros(1_577_836_800_000_000).unwrap()
}

/// Documents as stored, by id text (sorted, as selections return them).
#[derive(Debug, Clone, Default)]
pub(crate) struct Memory {
    pub(crate) docs: BTreeMap<String, StoredDocument>,
    /// How many times planning read a document.
    pub(crate) reads: usize,
}

/// A query the memory source cannot answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UnsupportedQuery(pub(crate) String);

impl Memory {
    /// Documents stored at revision `r0`.
    pub(crate) fn with(docs: &[serde_json::Value]) -> Self {
        let mut memory = Self::default();
        for doc in docs {
            let body = fixtures::doc(doc);
            let id = body.get("_id").and_then(Value::as_str).unwrap().to_owned();
            let rev: Rev = TransactionId::try_from("r0".to_owned()).unwrap().into();
            let updated_at = stored_at();
            let stored = StoredDocument {
                rev,
                updated_at,
                body,
            };
            memory.docs.insert(id, stored);
        }
        memory
    }

    /// Marks the documents `ids` as last written at `at`.
    pub(crate) fn updated(&mut self, ids: &[&str], at: Timestamp) {
        for id in ids {
            self.docs.get_mut(*id).unwrap().updated_at = at;
        }
    }

    /// Stores what `plan` writes, as the store would after committing it.
    pub(crate) fn commit(&mut self, plan: &TxnPlan, txn: &TransactionId) {
        for write in plan.writes() {
            let id = write.id.to_string();
            if let Some(before) = write.before {
                assert_eq!(
                    self.docs.get(&id).map(|d| &d.rev),
                    Some(&before.rev),
                    "{id}"
                );
            }
            match write.after {
                Some(body) => {
                    let rev = txn.clone().into();
                    let body = body.clone();
                    let updated_at = write.updated_at;
                    let stored = StoredDocument {
                        rev,
                        updated_at,
                        body,
                    };
                    self.docs.insert(id, stored);
                }
                None => {
                    self.docs.remove(&id);
                }
            }
        }
    }

    /// The stored documents as JSON, by id.
    pub(crate) fn json(&self) -> BTreeMap<String, serde_json::Value> {
        let docs = self.docs.iter();
        docs.map(|(id, d)| (id.clone(), fixtures::json(&d.body)))
            .collect()
    }
}

impl TxnSource for Memory {
    type Error = UnsupportedQuery;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        self.reads += 1;
        Ok(self.docs.get(&id.to_string()).cloned())
    }

    /// `*[_id in $ids]` and `*[_type == $type]`, in id order.
    fn select(
        &mut self,
        query: &str,
        params: &Object,
        view: &TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        type Filter = Box<dyn Fn(&str, &Value) -> bool>;
        let matches: Filter = match query {
            "*[_id in $ids]" => {
                let ids = params.get("ids").and_then(Value::as_array);
                let ids: Vec<String> = ids.map_or_default(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                });
                Box::new(move |id, _| ids.iter().any(|wanted| wanted == id))
            }
            "*[_type == $type]" => {
                let wanted = params
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                Box::new(move |_, doc| {
                    doc.get("_type").and_then(Value::as_str) == wanted.as_deref()
                })
            }
            other => return Err(UnsupportedQuery(other.to_owned())),
        };
        let mut current: BTreeMap<String, Option<Value>> = self
            .docs
            .iter()
            .map(|(id, d)| (id.clone(), Some(d.body.clone())))
            .collect();
        for (id, value) in view.touched() {
            current.insert(id.to_string(), value.cloned());
        }
        let selected = current.into_iter().filter_map(|(id, doc)| {
            let doc = doc?;
            matches(&id, &doc).then(|| id.parse::<DocumentId>().unwrap())
        });
        Ok(selected.take(limit).collect())
    }
}

/// Generated ids `gen-1`, `gen-2`, …, keys `key1`, `key2`, ….
#[derive(Debug, Default)]
pub(crate) struct Sequence(u32);

impl IdGenerator for Sequence {
    fn document_id(&mut self) -> Str {
        self.0 += 1;
        Str::from(format!("gen-{}", self.0))
    }

    fn array_key(&mut self) -> Str {
        self.0 += 1;
        Str::from(format!("key{}", self.0))
    }
}

/// The settings a test plans with.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Settings {
    pub(crate) array_keys: ArrayKeys,
    pub(crate) max_selected: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            array_keys: ArrayKeys::AsSent,
            max_selected: 10_000,
        }
    }
}

/// The transaction id `name`.
pub(crate) fn txn(name: &str) -> TransactionId {
    TransactionId::try_from(name.to_owned()).unwrap()
}

/// Plans `mutations` as transaction `txn` over `source`.
pub(crate) fn plan_with<'m, S: TxnSource>(
    mutations: &'m [Mutation],
    source: &mut S,
    txn: &TransactionId,
    settings: Settings,
    ids: &mut Sequence,
) -> Result<TxnPlan<'m>, TxnError<S::Error>> {
    let mut ctx = TxnContext {
        transaction: txn,
        now: now(),
        semantics: Semantics::ContentLake,
        array_keys: settings.array_keys,
        max_selected: settings.max_selected,
        ids,
    };
    plan_transaction(mutations, source, &mut ctx)
}

/// [`plan_with`] with the default settings, as transaction `t1`.
pub(crate) fn plan<'m>(
    mutations: &'m [Mutation],
    memory: &mut Memory,
) -> Result<TxnPlan<'m>, TxnError<UnsupportedQuery>> {
    plan_source(mutations, memory)
}

/// [`plan`] over any source.
pub(crate) fn plan_source<'m, S: TxnSource>(
    mutations: &'m [Mutation],
    source: &mut S,
) -> Result<TxnPlan<'m>, TxnError<S::Error>> {
    plan_with(
        mutations,
        source,
        &txn("t1"),
        Settings::default(),
        &mut Sequence::default(),
    )
}

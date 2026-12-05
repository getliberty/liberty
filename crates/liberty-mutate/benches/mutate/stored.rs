//! Workload documents as the store holds them (with their system fields),
//! behind a [`TxnSource`] that hands each over once, as the store hands
//! over the rows it fetched: planning measured alone, without a source's
//! copying.

use std::convert::Infallible;
use std::hint::black_box;

use liberty_core::{DocumentId, DocumentIdRef, Timestamp, TransactionId};
use liberty_mutate::{
    ArrayKeys, Delete, DeleteHistory, IdGenerator, Mutation, Patch, Semantics, StoredDocument,
    Target, TxnContext, TxnPlan, TxnSource, TxnView, plan_transaction,
};
use liberty_value::{Object, Str, Value};
use serde::Deserialize;

use crate::workload::Workload;

/// A Studio transaction id (`uuid()`: 36 bytes, so `_rev` costs one
/// allocation per transaction).
pub(crate) const TXN: &str = "5b5bd0e4-5f0b-4bbc-9e4b-6f0a1c1d2e3f";
/// The transaction clock: 2026-12-05T10:00:00.123456Z.
pub(crate) fn clock() -> Timestamp {
    Timestamp::from_micros(1_796_464_800_123_456).unwrap_or_else(|e| panic!("{e}"))
}

/// When the stored documents were last written: 2026-01-01T00:00:00Z.
fn stored_at() -> Timestamp {
    Timestamp::from_micros(1_767_225_600_000_000).unwrap_or_else(|e| panic!("{e}"))
}

/// The workload's patch, retargeted at document `id`, and that document
/// as stored: the workload's document with `_id` = `id` and `_rev`,
/// `_createdAt` and `_updatedAt`, as every stored document has them.
pub(crate) fn for_id(w: &Workload, id: &str) -> (Mutation, (DocumentId, StoredDocument)) {
    let mut raw = w.raw_patch.clone();
    raw["id"] = serde_json::Value::from(id);
    let patch = Patch::deserialize(&raw).unwrap_or_else(|e| panic!("{e}"));
    let compiled = patch.into_compiled().unwrap_or_else(|e| panic!("{e}"));
    let mut body = w.doc.clone();
    if let Value::Object(object) = &mut body {
        object.insert("_id", Value::String(Str::new(id)));
        for key in ["_rev", "_createdAt", "_updatedAt"] {
            if object.get(key).is_none() {
                object.insert(key, Value::String(Str::new("2026-01-01T00:00:00Z")));
            }
        }
    }
    let rev = TransactionId::try_from("r0".to_owned()).unwrap_or_else(|e| panic!("{e}"));
    let stored = StoredDocument {
        rev: rev.into(),
        updated_at: stored_at(),
        body,
    };
    let id = id.parse().unwrap_or_else(|e| panic!("{e}"));
    (Mutation::Patch(compiled), (id, stored))
}

/// Holds stored documents and gives each to planning once (moved out).
#[derive(Clone)]
pub(crate) struct Rows(pub(crate) Vec<(DocumentId, StoredDocument)>);

impl TxnSource for Rows {
    type Error = Infallible;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Infallible> {
        let found = self.0.iter().position(|(row, _)| row == id);
        Ok(found.map(|at| self.0.swap_remove(at).1))
    }

    fn select(
        &mut self,
        _: &str,
        _: &Object,
        _: &TxnView<'_>,
        _: usize,
    ) -> Result<Vec<DocumentId>, Infallible> {
        Ok(Vec::new())
    }
}

/// No generated ids: the workloads patch by id.
pub(crate) struct NoIds;

impl IdGenerator for NoIds {
    fn document_id(&mut self) -> Str {
        panic!("the workloads generate no ids")
    }

    fn array_key(&mut self) -> Str {
        panic!("the workloads generate no keys")
    }
}

/// Plans `mutations` as one transaction over `source`.
pub(crate) fn plan<'m>(
    mutations: &'m [Mutation],
    source: &mut impl TxnSource<Error = Infallible>,
    txn: &TransactionId,
    now: Timestamp,
) -> TxnPlan<'m> {
    let mut ctx = TxnContext {
        transaction: txn,
        now,
        semantics: Semantics::ContentLake,
        array_keys: ArrayKeys::AsSent,
        max_selected: 10_000,
        ids: &mut NoIds,
    };
    plan_transaction(mutations, source, &mut ctx).unwrap_or_else(|e| panic!("{e}"))
}

/// Two touched documents, a published one and a draft, in a 10k-row scan.
pub(crate) struct ScanProbe {
    ids: Vec<String>,
    mutations: [Mutation; 3],
}

impl ScanProbe {
    pub(crate) fn new() -> Self {
        let ids = (0..5_000)
            .flat_map(|i| [format!("post-{i}"), format!("drafts.post-{i}")])
            .collect::<Vec<_>>();
        let delete = |target| {
            Mutation::Delete(Delete {
                target,
                history: DeleteHistory::Keep,
                if_revision_id: None,
            })
        };
        let target = |i: usize| Target::Id(ids[i].parse().unwrap_or_else(|e| panic!("{e}")));
        let mutations = [
            delete(target(0)),
            delete(target(3)),
            delete(Target::Query {
                query: "*".to_owned(),
                params: Object::default(),
            }),
        ];
        Self { ids, mutations }
    }

    pub(crate) fn run(&self, txn: &TransactionId, mut scan: impl FnMut(TxnView<'_>, &[String])) {
        let mut scans = 0;
        let mut source = Probe(|view: &TxnView<'_>| {
            scans += 1;
            scan(*view, &self.ids);
        });
        black_box(plan(&self.mutations, &mut source, txn, clock()));
        assert_eq!(scans, 1);
    }
}

struct Probe<F>(F);

impl<F: FnMut(&TxnView<'_>)> TxnSource for Probe<F> {
    type Error = Infallible;

    fn document(&mut self, _: &DocumentId) -> Result<Option<StoredDocument>, Infallible> {
        Ok(None)
    }

    fn select(
        &mut self,
        _: &str,
        _: &Object,
        view: &TxnView<'_>,
        _: usize,
    ) -> Result<Vec<DocumentId>, Infallible> {
        self.0(view);
        Ok(Vec::new())
    }
}

/// Isolate the per-row view lookup from SQL, result copying and planning.
pub(crate) fn lookup(view: TxnView<'_>, ids: &[String]) -> usize {
    ids.iter()
        .filter(|id| {
            let key =
                DocumentIdRef::try_from(black_box(id.as_str())).unwrap_or_else(|e| panic!("{e}"));
            view.lookup(key).is_some()
        })
        .count()
}

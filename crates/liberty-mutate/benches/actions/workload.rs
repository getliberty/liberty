//! The action workloads the bench times and the budget test counts: Studio's
//! hot paths on a Sanity-shaped 10 KB post, expanded against a source in
//! memory (reads cost an O(1) clone, as from the store's snapshot).

use std::collections::HashMap;
use std::convert::Infallible;

use liberty_core::{DocumentId, Rev, Timestamp, TransactionId};
use liberty_mutate::{
    Action, ActionSource, ArrayKeys, DocumentFamily, IdGenerator, Semantics, StoredDocument,
    TxnContext, TxnSource, TxnView, decode_patch_ops,
};
use liberty_value::{Object, Str, Value};

/// Documents by id, each at revision `r0`.
pub(crate) struct Source {
    docs: HashMap<DocumentId, Value>,
    rev: Rev,
}

impl TxnSource for Source {
    type Error = Infallible;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Infallible> {
        Ok(self.docs.get(id).map(|body| StoredDocument {
            rev: self.rev.clone(),
            updated_at: stored_at(),
            body: body.clone(),
        }))
    }

    fn select(
        &mut self,
        _: &str,
        _: &Object,
        _: &TxnView<'_>,
        _: usize,
    ) -> Result<Vec<DocumentId>, Infallible> {
        panic!("actions select by id only")
    }
}

impl ActionSource for Source {
    fn family_members(
        &mut self,
        families: &[DocumentFamily],
    ) -> Result<Vec<DocumentId>, Infallible> {
        let ids = self.docs.keys();
        let members = ids.filter(|id| families.iter().any(|f| f.contains(id)));
        Ok(members.cloned().collect())
    }
}

/// No generated ids: actions name every document.
pub(crate) struct NoIds;

impl IdGenerator for NoIds {
    fn document_id(&mut self) -> Str {
        panic!("actions generate no ids")
    }

    fn array_key(&mut self) -> Str {
        panic!("actions generate no keys")
    }
}

/// The context of the bench transaction.
pub(crate) fn context<'a>(txn: &'a TransactionId, ids: &'a mut NoIds) -> TxnContext<'a> {
    TxnContext {
        transaction: txn,
        now: now(),
        semantics: Semantics::ContentLake,
        array_keys: ArrayKeys::AsSent,
        max_selected: 10_000,
        ids,
    }
}

pub(crate) struct Workload {
    pub(crate) name: &'static str,
    pub(crate) label: &'static str,
    pub(crate) source: Source,
    pub(crate) actions: Vec<Action>,
}

pub(crate) fn txn() -> TransactionId {
    "bench-txn".parse().unwrap_or_else(|e| panic!("{e}"))
}

/// The transaction's clock.
fn now() -> Timestamp {
    Timestamp::from_micros(1_796_464_800_123_456).unwrap_or_else(|e| panic!("{e}"))
}

/// When the workload's documents were last written.
fn stored_at() -> Timestamp {
    Timestamp::from_micros(1_767_225_600_000_000).unwrap_or_else(|e| panic!("{e}"))
}

fn id(text: &str) -> DocumentId {
    text.parse().unwrap_or_else(|e| panic!("{text}: {e}"))
}

/// A post of about 10 KB: metadata, two references and 24 Portable Text
/// blocks with keyed spans.
pub(crate) fn post(id: &str) -> Value {
    let blocks: Vec<String> = (0..24)
        .map(|i| {
            format!(
                r#"{{"_key":"b{i}","_type":"block","style":"normal","markDefs":[],"children":[{{"_key":"s{i}","_type":"span","marks":[],"text":"Paragraph {i}: the quick brown fox jumps over the lazy dog, again and again, until the paragraph is long enough to look like prose in a real article body."}}]}}"#
            )
        })
        .collect();
    format!(
        r#"{{"_id":"{id}","_type":"post","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-02T00:00:00Z","_rev":"r0","title":"A post","slug":{{"_type":"slug","current":"a-post"}},"author":{{"_type":"reference","_ref":"person-1"}},"categories":[{{"_key":"c1","_type":"reference","_ref":"cat-1"}}],"body":[{}]}}"#,
        blocks.join(",")
    )
    .parse()
    .unwrap_or_else(|e| panic!("{e}"))
}

fn source(docs: &[&str]) -> Source {
    Source {
        docs: docs.iter().map(|doc| (id(doc), post(doc))).collect(),
        rev: "r0".parse().unwrap_or_else(|e| panic!("{e}")),
    }
}

/// The operations of an action's wire patch (which names no document).
fn ops(json: &str) -> Vec<liberty_mutate::PatchOp> {
    let patch: Value = json.parse().unwrap_or_else(|e| panic!("{e}"));
    decode_patch_ops(&patch).unwrap_or_else(|e| panic!("{e}"))
}

pub(crate) fn all() -> Vec<Workload> {
    vec![
        Workload {
            name: "publish",
            label: "publish a 10 KB draft over its published document",
            source: source(&["a", "drafts.a"]),
            actions: vec![Action::Publish {
                source: id("drafts.a"),
                published: id("a"),
                if_source_revision: None,
                if_published_revision: Some("r0".parse().unwrap_or_else(|e| panic!("{e}"))),
            }],
        },
        Workload {
            name: "edit_guard",
            label: "edit guard on an existing 10 KB draft",
            source: source(&["a", "drafts.a"]),
            actions: vec![Action::Edit {
                target: id("drafts.a"),
                published: id("a"),
                patch: ops(r#"{"unset":["_empty_action_guard_pseudo_field_"]}"#),
            }],
        },
        Workload {
            name: "first_edit",
            label: "first edit of a published 10 KB document (draft copied)",
            source: source(&["a"]),
            actions: vec![Action::Edit {
                target: id("drafts.a"),
                published: id("a"),
                patch: ops(r#"{"set":{"title":"Edited"}}"#),
            }],
        },
    ]
}

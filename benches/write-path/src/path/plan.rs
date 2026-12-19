//! Turns a write request into what the commit writes, in Rust, as the real
//! store will (WPD §6 step 3): apply each patch with `liberty-mutate`, set
//! `_rev` and the clamped `_updatedAt` (H3), serialise once with
//! `liberty_value::Value::write_json`, compute the mendoza effects and the
//! shadow projection. No I/O.

use anyhow::{Context, Result};
use liberty_mutate::{CompiledPatch, Patch, Semantics};
use liberty_value::{Object, Value};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

use crate::layout::Layout;

/// One document of a request: a patch, optionally guarded by `ifRevisionID`.
#[derive(Debug, Clone)]
pub(crate) struct DocPatch {
    pub(crate) id: String,
    /// The patch as received (`{"id": …, "set": …}`), for `txn_log`.
    pub(crate) wire: String,
    pub(crate) compiled: CompiledPatch,
    pub(crate) if_revision: Option<String>,
}

impl DocPatch {
    /// A `set` patch of `fields` on `id`.
    pub(crate) fn set(
        id: &str,
        fields: &serde_json::Value,
        if_revision: Option<String>,
    ) -> Result<Self> {
        let wire = serde_json::json!({"id": id, "set": fields}).to_string();
        let patch: Patch = serde_json::from_str(&wire).context("bench patch does not parse")?;
        Ok(Self {
            id: id.to_owned(),
            wire,
            compiled: patch.compile()?,
            if_revision,
        })
    }
}

/// A write request: one transaction over one or more documents.
#[derive(Debug, Clone)]
pub(crate) struct WriteRequest {
    pub(crate) ds: i32,
    pub(crate) txn: String,
    pub(crate) docs: Vec<DocPatch>,
    /// Take the family advisory locks (actions, query-selected mutations).
    pub(crate) family_lock: bool,
}

impl WriteRequest {
    /// The ids the read step fetches, sorted (the commit's lock order).
    pub(crate) fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.docs.iter().map(|d| d.id.clone()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// A committed document as the writer sees it.
#[derive(Debug, Clone)]
pub(crate) struct DocState {
    pub(crate) rev: String,
    pub(crate) updated_at: OffsetDateTime,
    pub(crate) body: Value,
}

/// One document write of a planned transaction.
#[derive(Debug, Clone)]
pub(crate) struct DocWrite {
    pub(crate) id: String,
    pub(crate) expected: String,
    pub(crate) doc_type: String,
    pub(crate) body: String,
    pub(crate) shadow: Option<String>,
    /// The new state (for a writer's in-memory view).
    pub(crate) state: DocState,
}

/// A planned transaction: the arrays of `commit_txn`.
#[derive(Debug, Clone)]
pub(crate) struct TxnPlan {
    pub(crate) txn: String,
    pub(crate) at: OffsetDateTime,
    /// Sorted by id.
    pub(crate) writes: Vec<DocWrite>,
    pub(crate) mutations: String,
    pub(crate) effects: String,
}

/// Why a request cannot be planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PlanError {
    /// A patched document does not exist.
    Missing(String),
    /// `ifRevisionID` differs from the current revision (provisional: the
    /// caller checks `txn_index` first, C2).
    RevisionMismatch,
    /// The patch did not apply.
    Apply(String),
}

/// `at` truncated to microseconds (PostgreSQL's `timestamptz` precision),
/// so the column and the `_updatedAt` text name the same instant.
pub(crate) fn micros(at: OffsetDateTime) -> OffsetDateTime {
    at - Duration::nanoseconds(i64::from(at.nanosecond() % 1_000))
}

/// Plans `req` against `current` (the documents of `req.ids()`, as read),
/// at API time `now`. `O(patched paths + document size)` per document:
/// one serialisation and two mendoza diffs over shared subtrees.
pub(crate) fn plan(
    req: &WriteRequest,
    current: &dyn Fn(&str) -> Option<DocState>,
    now: OffsetDateTime,
    layout: Layout,
) -> Result<TxnPlan, PlanError> {
    let mut docs: Vec<(String, DocState, DocState)> = Vec::with_capacity(req.docs.len());
    for patch in &req.docs {
        let before = match docs.iter().find(|(id, _, _)| *id == patch.id) {
            Some((_, _, after)) => after.clone(),
            None => current(&patch.id).ok_or_else(|| PlanError::Missing(patch.id.clone()))?,
        };
        if patch
            .if_revision
            .as_ref()
            .is_some_and(|rev| *rev != before.rev)
        {
            return Err(PlanError::RevisionMismatch);
        }
        let body =
            liberty_mutate::apply(before.body.clone(), &patch.compiled, Semantics::ContentLake)
                .map_err(|error| PlanError::Apply(error.to_string()))?;
        let after = DocState {
            rev: req.txn.clone(),
            updated_at: before.updated_at,
            body,
        };
        match docs.iter_mut().find(|(id, _, _)| *id == patch.id) {
            Some(entry) => entry.2 = after,
            None => docs.push((patch.id.clone(), before, after)),
        }
    }
    // H3: `_updatedAt` = max(now, every predecessor's + 1 µs).
    let at = docs
        .iter()
        .map(|(_, before, _)| before.updated_at + Duration::microseconds(1))
        .fold(micros(now), OffsetDateTime::max);
    let stamp = at
        .format(&Rfc3339)
        .map_err(|error| PlanError::Apply(error.to_string()))?;
    docs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut writes = Vec::with_capacity(docs.len());
    let mut effects = Object::new();
    for (id, before, mut after) in docs {
        if let Value::Object(fields) = &mut after.body {
            fields.insert("_rev", Value::from(req.txn.as_str()));
            fields.insert("_updatedAt", Value::from(stamp.as_str()));
        }
        after.updated_at = at;
        let apply = liberty_mendoza::create_patch(&before.body, &after.body)
            .map_err(|error| PlanError::Apply(error.to_string()))?;
        let revert = liberty_mendoza::create_patch(&after.body, &before.body)
            .map_err(|error| PlanError::Apply(error.to_string()))?;
        let mut effect = Object::new();
        effect.insert("apply", apply.to_value());
        effect.insert("revert", revert.to_value());
        effects.insert(id.as_str(), Value::Object(effect));
        let doc_type = after
            .body
            .get("_type")
            .and_then(Value::as_str)
            .ok_or_else(|| PlanError::Apply(format!("{id} has no string _type")))?
            .to_owned();
        writes.push(DocWrite {
            expected: before.rev,
            doc_type,
            body: after.body.to_json_string(),
            shadow: layout.shadow_text(&after.body),
            id,
            state: after,
        });
    }
    let mutations = format!(
        "[{}]",
        req.docs
            .iter()
            .map(|d| format!("{{\"patch\":{}}}", d.wire))
            .collect::<Vec<_>>()
            .join(",")
    );
    Ok(TxnPlan {
        txn: req.txn.clone(),
        at,
        writes,
        mutations,
        effects: Value::Object(effects).to_json_string(),
    })
}

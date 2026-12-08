//! Pure encoding and revision validation helpers for mirror baseline batches
//! and live transaction operations (including multi-document and delete overlap
//! reconciliation during bootstrap catch-up).

use std::collections::BTreeMap;

use liberty_core::DocumentId;
use liberty_value::Value as DocValue;
use time::OffsetDateTime;

use super::{MirrorBaselineDoc, MirrorOp};
use crate::documents::shadow::shadow;
use crate::error::StoreError;
use crate::log::effects_value;

pub(super) struct BaselineTxnGroup {
    pub(super) txn_id: String,
    pub(super) ids: Vec<String>,
    pub(super) prev_revs: Vec<String>,
    pub(super) mutations_inner: String,
    pub(super) effects_inner: String,
}

pub(super) struct EncodedBaseline {
    pub(super) ids: Vec<String>,
    pub(super) types: Vec<String>,
    pub(super) revs: Vec<String>,
    pub(super) bodies: Vec<String>,
    pub(super) idx: Vec<String>,
    pub(super) created_at: Vec<OffsetDateTime>,
    pub(super) updated_at: Vec<OffsetDateTime>,
    pub(super) groups: Vec<BaselineTxnGroup>,
}

pub(super) enum OpPlan {
    AlreadyReflected,
    Apply(Box<PreparedOp>),
}

pub(super) struct PreparedOp {
    pub(super) id: String,
    pub(super) prev_rev: String,
    pub(super) mutation_json: String,
    pub(super) effect_json: String,
    pub(super) write: OpWrite,
}

pub(super) enum OpWrite {
    Upsert {
        doc_type: String,
        rev: String,
        created_at: OffsetDateTime,
        updated_at: OffsetDateTime,
        body: String,
        idx: String,
    },
    Delete {
        expected_rev: String,
    },
}

pub(super) fn plan_one_op(
    op: MirrorOp,
    existing: Option<(String, String)>,
    allow_overlap: bool,
) -> Result<OpPlan, StoreError> {
    match op {
        MirrorOp::Upsert {
            id,
            doc_type,
            rev,
            previous_rev,
            created_at,
            updated_at,
            body,
        } => {
            let id_str = id.to_string();
            if allow_overlap
                && let Some((ref cur_rev, ref cur_body)) = existing
                && cur_rev == rev.as_str()
                && json_equal(cur_body, body.as_json())
            {
                return Ok(OpPlan::AlreadyReflected);
            }
            check_prev_rev(
                &id,
                existing.as_ref().map(|(r, _)| r.as_str()),
                previous_rev.as_ref().map(liberty_core::Rev::as_str),
            )?;
            let before = existing
                .as_ref()
                .map(|(_, b)| parse_doc_value(&id_str, b))
                .transpose()?
                .unwrap_or(DocValue::Null);
            let after = parse_doc_value(&id_str, body.as_json())?;
            let idx = shadow(&after).to_json_string();
            let effect_json = compute_effect(&id_str, &before, &after)?;
            let mutation_json = format!(r#"{{"createOrReplace":{}}}"#, body.as_json());
            Ok(OpPlan::Apply(Box::new(PreparedOp {
                id: id_str,
                prev_rev: existing.map_or_default(|(r, _)| r),
                mutation_json,
                effect_json,
                write: OpWrite::Upsert {
                    doc_type,
                    rev: rev.to_string(),
                    created_at: created_at.to_offset_date_time(),
                    updated_at: updated_at.to_offset_date_time(),
                    body: body.as_json().to_owned(),
                    idx,
                },
            })))
        }
        MirrorOp::Delete { id, previous_rev } => {
            plan_delete(&id, &previous_rev, existing, allow_overlap)
        }
    }
}

fn plan_delete(
    id: &DocumentId,
    previous_rev: &liberty_core::Rev,
    existing: Option<(String, String)>,
    allow_overlap: bool,
) -> Result<OpPlan, StoreError> {
    if allow_overlap && existing.is_none() {
        return Ok(OpPlan::AlreadyReflected);
    }
    check_prev_rev(
        id,
        existing.as_ref().map(|(r, _)| r.as_str()),
        Some(previous_rev.as_str()),
    )?;
    let id_str = id.to_string();
    let (_, before_body) =
        existing.ok_or_else(|| StoreError::MirrorRevisionGap { id: id_str.clone() })?;
    let before = parse_doc_value(&id_str, &before_body)?;
    let effect_json = compute_effect(&id_str, &before, &DocValue::Null)?;
    let id_json = json_quote(&id_str)?;
    Ok(OpPlan::Apply(Box::new(PreparedOp {
        id: id_str,
        prev_rev: previous_rev.to_string(),
        mutation_json: format!(r#"{{"delete":{{"id":{id_json}}}}}"#),
        effect_json,
        write: OpWrite::Delete {
            expected_rev: previous_rev.to_string(),
        },
    })))
}

fn check_prev_rev(
    id: &DocumentId,
    current: Option<&str>,
    expected: Option<&str>,
) -> Result<(), StoreError> {
    if current != expected {
        return Err(StoreError::MirrorRevisionGap { id: id.to_string() });
    }
    Ok(())
}

pub(super) fn encode_baseline(
    mut docs: Vec<MirrorBaselineDoc>,
) -> Result<EncodedBaseline, StoreError> {
    docs.sort_by(|a, b| a.id.to_string().as_bytes().cmp(b.id.to_string().as_bytes()));
    let n = docs.len();
    let mut enc = EncodedBaseline {
        ids: Vec::with_capacity(n),
        types: Vec::with_capacity(n),
        revs: Vec::with_capacity(n),
        bodies: Vec::with_capacity(n),
        idx: Vec::with_capacity(n),
        created_at: Vec::with_capacity(n),
        updated_at: Vec::with_capacity(n),
        groups: Vec::new(),
    };
    let mut grouped: BTreeMap<String, BaselineTxnGroup> = BTreeMap::new();
    for doc in docs {
        push_baseline_doc(&mut enc, &mut grouped, doc)?;
    }
    enc.groups = grouped.into_values().collect();
    Ok(enc)
}

fn push_baseline_doc(
    enc: &mut EncodedBaseline,
    grouped: &mut BTreeMap<String, BaselineTxnGroup>,
    doc: MirrorBaselineDoc,
) -> Result<(), StoreError> {
    let id = doc.id.to_string();
    let after = parse_doc_value(&id, doc.body.as_json())?;
    let idx = shadow(&after).to_json_string();
    let effect = compute_effect(&id, &DocValue::Null, &after)?;
    let key = json_quote(&id)?;
    let rev_str = doc.rev.to_string();
    let txn_id = doc.rev.transaction().as_str().to_owned();
    let updated_at = doc.updated_at.to_offset_date_time();

    let group = grouped
        .entry(txn_id.clone())
        .or_insert_with(|| BaselineTxnGroup {
            txn_id,
            ids: Vec::new(),
            prev_revs: Vec::new(),
            mutations_inner: String::new(),
            effects_inner: String::new(),
        });
    if !group.mutations_inner.is_empty() {
        group.mutations_inner.push(',');
        group.effects_inner.push(',');
    }
    group.mutations_inner.push_str(r#"{"createOrReplace":"#);
    group.mutations_inner.push_str(doc.body.as_json());
    group.mutations_inner.push('}');
    group.effects_inner.push_str(&key);
    group.effects_inner.push(':');
    group.effects_inner.push_str(&effect);
    group.ids.push(id.clone());
    group.prev_revs.push(String::new());

    enc.ids.push(id);
    enc.types.push(doc.doc_type);
    enc.revs.push(rev_str);
    enc.bodies.push(doc.body.as_json().to_owned());
    enc.idx.push(idx);
    enc.created_at.push(doc.created_at.to_offset_date_time());
    enc.updated_at.push(updated_at);
    Ok(())
}

fn json_equal(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    match (
        serde_json::from_str::<serde_json::Value>(left),
        serde_json::from_str::<serde_json::Value>(right),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn parse_doc_value(id: &str, body: &str) -> Result<DocValue, StoreError> {
    body.parse()
        .map_err(|error: liberty_value::Error| StoreError::InvalidDocument {
            id: id.to_owned(),
            reason: error.to_string(),
        })
}

pub(super) fn checked_count(len: usize) -> Result<(u64, i64), StoreError> {
    let as_u64 = u64::try_from(len).map_err(|err| {
        tracing::error!(%err, len, "mirror batch count overflows u64");
        StoreError::Invariant("mirror batch count overflows u64")
    })?;
    let as_i64 = i64::try_from(len).map_err(|err| {
        tracing::error!(%err, len, "mirror batch count overflows i64");
        StoreError::Invariant("mirror batch count overflows i64")
    })?;
    Ok((as_u64, as_i64))
}

pub(super) fn json_quote(value: &str) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|err| {
        tracing::error!(%err, "failed to serialize JSON string key");
        StoreError::Invariant("serialize JSON string")
    })
}

fn compute_effect(id: &str, before: &DocValue, after: &DocValue) -> Result<String, StoreError> {
    effects_value(before, after)
        .map(|effects| effects.to_json_string())
        .map_err(|error| StoreError::Effects {
            id: id.to_owned(),
            error,
        })
}

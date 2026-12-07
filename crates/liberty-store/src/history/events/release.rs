//! Release document lifecycle transitions (`release.sql`) fed into the one
//! event deriver (`derive.rs`): derives `ScheduleVersion`, `UnscheduleVersion`,
//! and `PublishCause::ReleaseSchedule` directly from `_.releases.<r>`'s writes
//! in the sequenced log via [`crate::log::apply_effect`] (no stored cause
//! column). O(release writes).

use liberty_core::{
    RELEASE_DOCUMENT_PREFIX, ReleaseId, ReleaseState, Rev, Timestamp, TransactionId,
};
use liberty_mendoza::Patch;
use liberty_value::Value;

use super::family::decode_txn_stamp;
use super::model::ScheduleState;
use crate::error::StoreError;
use crate::log::{Seq, apply_effect, invalid};
use crate::pool::TrackedPool;

/// One lifecycle transition of a release document `_.releases.<r>`.
#[derive(Debug, Clone)]
pub(crate) struct ReleaseTransition {
    pub(crate) seq: Seq,
    pub(crate) txn: TransactionId,
    pub(crate) committed_at: Timestamp,
    pub(crate) author: Option<String>,
    pub(crate) release: ReleaseId,
    pub(crate) kind: ReleaseTransitionKind,
    /// Reconstructed `_.releases.<r>` document body immediately after this
    /// transition (evaluated per transition against body-dependent grants).
    pub(crate) doc: Option<Value>,
}

/// Which release lifecycle transition happened at a transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReleaseTransitionKind {
    Created,
    Scheduled {
        publish_at: Timestamp,
        state: ScheduleState,
    },
    Unscheduled,
    Published {
        from_schedule: bool,
    },
    Archived,
    Unarchived,
}

/// Replayed lifecycle transitions and last non-null body of one release.
pub(crate) struct ReleaseReplay {
    pub(crate) transitions: Vec<ReleaseTransition>,
    pub(crate) last_doc: Option<Value>,
}

/// One stored write of a release document from `release.sql`.
struct ReleaseWrite {
    seq: Seq,
    txn: TransactionId,
    committed_at: Timestamp,
    author: Option<String>,
    apply: String,
}

/// Reads all lifecycle transitions of `releases` in dataset `ds` at
/// `seq < upper_seq`, sorted ascending by `seq` (so the backward deriver pops
/// newest first). Full release history is replayed so each `Scheduled`
/// transition knows whether a later write (`>= upper_seq`) unscheduled or
/// published it.
pub(crate) async fn load_transitions(
    pool: &TrackedPool,
    ds: i32,
    releases: &[ReleaseId],
    upper_seq: Seq,
) -> Result<Vec<ReleaseTransition>, StoreError> {
    if releases.is_empty() {
        return Ok(Vec::new());
    }
    let grouped = fetch_grouped_writes(pool, ds, releases).await?;
    let mut transitions = Vec::new();
    for (release, writes) in grouped {
        transitions.extend(replay_release(&release, &writes)?.transitions);
    }
    transitions.retain(|t| t.seq < upper_seq);
    transitions.sort_by_key(|t| t.seq);
    Ok(transitions)
}

/// Loads all lifecycle transitions and the last non-null body of one release
/// document (`_.releases.<release>`), ordered ascending by `seq`.
pub(crate) async fn load_release_replay(
    pool: &TrackedPool,
    ds: i32,
    release: &ReleaseId,
) -> Result<ReleaseReplay, StoreError> {
    let grouped = fetch_grouped_writes(pool, ds, std::slice::from_ref(release)).await?;
    match grouped.into_iter().next() {
        Some((rel, writes)) => replay_release(&rel, &writes),
        None => Ok(ReleaseReplay {
            transitions: Vec::new(),
            last_doc: None,
        }),
    }
}

async fn fetch_grouped_writes(
    pool: &TrackedPool,
    ds: i32,
    releases: &[ReleaseId],
) -> Result<Vec<(ReleaseId, Vec<ReleaseWrite>)>, StoreError> {
    let doc_ids: Vec<String> = releases.iter().map(ReleaseId::document_id_text).collect();
    let rows = sqlx::query_file!("src/history/events/release.sql", ds, &doc_ids)
        .fetch_all(pool)
        .await?;
    let mut grouped: Vec<(ReleaseId, Vec<ReleaseWrite>)> = Vec::new();
    for row in rows {
        let release = parse_release_id(&row.doc_id)?;
        let apply = row.apply.ok_or_else(|| {
            invalid(
                "txn_log.effects",
                &row.doc_id,
                "no apply effect for release write",
            )
        })?;
        let (seq, txn, committed_at) = decode_txn_stamp(row.seq, &row.txn_id, row.committed_at)?;
        let write = ReleaseWrite {
            seq,
            txn,
            committed_at,
            author: row.author,
            apply,
        };
        match grouped.last_mut() {
            Some((current, list)) if *current == release => list.push(write),
            _ => grouped.push((release, vec![write])),
        }
    }
    Ok(grouped)
}

/// Replays one release document's writes oldest-first via [`apply_effect`]
/// (D2) to extract its lifecycle transitions and last non-null body.
fn replay_release(
    release: &ReleaseId,
    writes: &[ReleaseWrite],
) -> Result<ReleaseReplay, StoreError> {
    let mut doc = Value::Null;
    let mut last_doc = None;
    let mut out = Vec::new();
    let mut was_scheduled = false;
    let doc_label = release.document_id_text();
    for w in writes {
        let before = parse_state(&doc);
        let rev = Rev::from(w.txn.clone());
        doc = apply_patch_json(&doc_label, &doc, &w.apply, &rev)?;
        if !doc.is_null() {
            last_doc = Some(doc.clone());
        }
        let after = parse_state(&doc);
        if let Some(kind) =
            classify_transition(release, before, after, &doc, &mut was_scheduled, &mut out)?
        {
            out.push(ReleaseTransition {
                seq: w.seq,
                txn: w.txn.clone(),
                committed_at: w.committed_at,
                author: w.author.clone(),
                release: release.clone(),
                kind,
                doc: (!doc.is_null()).then(|| doc.clone()),
            });
        }
    }
    Ok(ReleaseReplay {
        transitions: out,
        last_doc,
    })
}

/// Parses one stored mendoza patch JSON string and applies it to `base` at
/// revision `rev` via [`apply_effect`] (shared by release replay and version
/// document reconstruction).
pub(crate) fn apply_patch_json(
    doc_id: &str,
    base: &Value,
    patch_json: &str,
    rev: &Rev,
) -> Result<Value, StoreError> {
    let patch_val = Value::from_slice(patch_json.as_bytes())
        .map_err(|e| invalid("txn_log.effects", doc_id, e))?;
    let patch = Patch::from_value(&patch_val).map_err(|error| StoreError::Effects {
        id: doc_id.to_owned(),
        error,
    })?;
    apply_effect(base, &patch, rev).map_err(|error| StoreError::Effects {
        id: doc_id.to_owned(),
        error,
    })
}

fn classify_transition(
    release: &ReleaseId,
    before: Option<ReleaseState>,
    after: Option<ReleaseState>,
    doc: &Value,
    was_scheduled: &mut bool,
    out: &mut [ReleaseTransition],
) -> Result<Option<ReleaseTransitionKind>, StoreError> {
    let from_schedule = *was_scheduled || before == Some(ReleaseState::Scheduled);
    let kind = match (before, after) {
        (None, Some(ReleaseState::Active)) => Some(ReleaseTransitionKind::Created),
        (b, Some(ReleaseState::Scheduled)) if b != Some(ReleaseState::Scheduled) => {
            *was_scheduled = true;
            return Ok(Some(ReleaseTransitionKind::Scheduled {
                publish_at: parse_publish_at(release, doc)?,
                state: ScheduleState::Pending,
            }));
        }
        (_, Some(ReleaseState::Active)) if from_schedule => {
            resolve_pending_schedule(out, ScheduleState::Unscheduled);
            Some(ReleaseTransitionKind::Unscheduled)
        }
        (b, Some(ReleaseState::Published)) if b != Some(ReleaseState::Published) => {
            if from_schedule {
                resolve_pending_schedule(out, ScheduleState::Published);
            }
            Some(ReleaseTransitionKind::Published { from_schedule })
        }
        (b, Some(ReleaseState::Archived)) if b != Some(ReleaseState::Archived) => {
            Some(ReleaseTransitionKind::Archived)
        }
        (Some(ReleaseState::Archived), Some(ReleaseState::Active)) => {
            Some(ReleaseTransitionKind::Unarchived)
        }
        _ => None,
    };
    if matches!(
        after,
        Some(ReleaseState::Active | ReleaseState::Archived | ReleaseState::Published) | None
    ) {
        *was_scheduled = false;
    }
    Ok(kind)
}

fn resolve_pending_schedule(out: &mut [ReleaseTransition], next_state: ScheduleState) {
    for transition in out.iter_mut().rev() {
        if let ReleaseTransitionKind::Scheduled { state, .. } = &mut transition.kind {
            if *state == ScheduleState::Pending {
                *state = next_state;
            }
            break;
        }
    }
}

fn parse_release_id(doc_id: &str) -> Result<ReleaseId, StoreError> {
    let raw = doc_id
        .strip_prefix(RELEASE_DOCUMENT_PREFIX)
        .ok_or_else(|| invalid("txn_docs.doc_id", doc_id, "not a release document id"))?;
    raw.parse()
        .map_err(|e| invalid("txn_docs.doc_id", doc_id, e))
}

fn parse_state(doc: &Value) -> Option<ReleaseState> {
    let text = doc.get("state").and_then(Value::as_str)?;
    ReleaseState::ALL.into_iter().find(|s| s.as_str() == text)
}

fn parse_publish_at(release: &ReleaseId, doc: &Value) -> Result<Timestamp, StoreError> {
    let text = doc
        .get("publishAt")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid(
                "txn_log.effects",
                release,
                "scheduled release document has no publishAt string",
            )
        })?;
    text.parse()
        .map_err(|e| invalid("txn_log.effects", text, e))
}

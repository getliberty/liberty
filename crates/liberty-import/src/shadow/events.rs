//! Replay an ordered capture inside the rehearsal transaction. Keep only the
//! active group's identifiers and the latest complete cursor in memory.
//! PostgreSQL remembers group and cursor digests. A failure anywhere
//! discards the entire rehearsal.

use std::path::Path;

use liberty_core::{ImportLimits, Rev};
use liberty_store::ShadowRehearsal;
use liberty_wire::{ListenEvent, MutationEvent, Transition};
use serde_json::Value;

use super::group::TransactionGroupAccumulator;
use super::{Lines, ShadowError};
use crate::document::header::{Header, object};

async fn open(path: &Path, limits: ImportLimits) -> Result<Lines, ShadowError> {
    let mut lines = Lines::open("listener capture", path, limits)?;
    let welcome = lines.next().await?.ok_or(ShadowError::Stream {
        event: 0,
        reason: "missing initial welcome",
    })?;
    if !matches!(decode(&welcome.1, 0)?, ListenEvent::Welcome(_)) {
        return Err(ShadowError::Stream {
            event: 0,
            reason: "expected initial welcome",
        });
    }
    Ok(lines)
}

pub(super) async fn replay(
    state: &mut ShadowRehearsal,
    path: &Path,
    limits: ImportLimits,
) -> Result<(u64, u64), ShadowError> {
    let mut lines = open(path, limits).await?;
    let mut transactions = 0;
    let mut events = 0;
    let mut group = TransactionGroupAccumulator::new(limits.chunk_bytes);
    let mut checkpoint = None;
    let mut record = 0;
    while let Some((_, raw)) = lines.next().await? {
        record += 1;
        let refuse = |reason| ShadowError::Stream {
            event: record,
            reason,
        };
        let event = match decode(&raw, record)? {
            ListenEvent::Mutation(event) => event,
            ListenEvent::Welcomeback(_) => {
                confirm_resume(&raw, checkpoint.take()).map_err(refuse)?;
                continue;
            }
            _ => return Err(refuse("interrupted stream, capture a new baseline")),
        };
        let completed = group.accept(&event, raw.len() as u64).map_err(refuse)?;
        let before = state.document(&event.document_id).await?;
        match resolve(&event, before.as_ref()).map_err(refuse)? {
            Change::Apply => {
                state
                    .replace(&event.document_id, event.result.as_ref())
                    .await?;
            }
            Change::SnapshotOverlap => {}
        }
        events += 1;
        checkpoint = None;
        if let Some(mut done) = completed {
            if !state.claim_group(&done.transaction, &done.cursors).await? {
                return Err(refuse("repeated transaction or event ID"));
            }
            checkpoint = done.cursors.pop();
            transactions += 1;
        }
    }
    if group.has_incomplete() {
        return Err(ShadowError::Stream {
            event: record + 1,
            reason: "incomplete final transaction",
        });
    }
    Ok((transactions, events))
}

// The wire handshake alone cannot tell us which cursor was requested.
// Decode the operator's additional evidence only at a reconnect.
fn confirm_resume(raw: &str, checkpoint: Option<String>) -> Result<(), &'static str> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Resume {
        request_last_event_id: String,
    }

    let last = checkpoint.ok_or("resume outside a transaction boundary, capture a new baseline")?;
    let request: Resume = object(
        raw,
        "missing or invalid requestLastEventId, capture a new baseline",
    )?;
    if request.request_last_event_id != last {
        return Err("resume cursor differs from last complete event, capture a new baseline");
    }
    Ok(())
}

fn decode(raw: &str, event: u64) -> Result<ListenEvent<Value>, ShadowError> {
    object(
        raw,
        "missing or invalid listener fields. Include the SSE event name as the top-level type",
    )
    .map_err(|reason| ShadowError::Stream { event, reason })
}

enum Change {
    Apply,
    SnapshotOverlap,
}

/// Validated full-dataset mutation transition shared by offline shadow
/// rehearsal and the live continuous mirror daemon.
#[derive(Debug, Clone, Copy)]
pub enum VerifiedTransition<'a> {
    /// Document created (`appear`, `previous_rev == None`) or updated (`update`, `previous_rev == Some`).
    Upsert(&'a Value),
    /// Document deleted (`disappear`, `result == None`) from its prior revision.
    Delete(&'a Rev),
}

/// Validates that a listener `MutationEvent` has a consistent `(transaction_id,
/// result_rev, transition, previous_rev, result)` envelope for unfiltered
/// full-dataset replication.
pub fn validate_full_dataset_mutation(
    event: &MutationEvent,
) -> Result<VerifiedTransition<'_>, &'static str> {
    if event.result_rev.transaction() != &event.transaction_id
        || event.previous_rev.as_ref() == Some(&event.result_rev)
    {
        return Err("inconsistent transaction and revision");
    }
    if let Some(previous) = &event.previous {
        let header = previous.as_ref().map(Header::parse).transpose()?;
        if header.as_ref().map(|h| &h.rev) != event.previous_rev.as_ref()
            || header.is_some_and(|h| h.id != event.document_id)
        {
            return Err("previous document identity differs from event");
        }
    }
    match (event.transition, &event.previous_rev, &event.result) {
        (Transition::Appear, None, Some(body)) | (Transition::Update, Some(_), Some(body)) => {
            Ok(VerifiedTransition::Upsert(body))
        }
        (Transition::Disappear, Some(prev_rev), None) => Ok(VerifiedTransition::Delete(prev_rev)),
        _ => Err("inconsistent full-dataset transition, previous revision or result"),
    }
}

/// An exact singleton result can already be in the opening snapshot. A
/// missing document cannot prove a deletion was seen, so require its prior
/// revision even when the expected snapshot would otherwise agree.
fn resolve(event: &MutationEvent, before: Option<&Value>) -> Result<Change, &'static str> {
    if let VerifiedTransition::Upsert(body) = validate_full_dataset_mutation(event)? {
        let header = Header::parse(body)?;
        if header.id != event.document_id || header.rev != event.result_rev {
            return Err("result identity differs from event");
        }
    }
    if event.transaction_total_events == 1 && before.is_some() && before == event.result.as_ref() {
        return Ok(Change::SnapshotOverlap);
    }
    let current = before.map(Header::parse).transpose()?;
    if current.as_ref().map(|h| &h.rev) != event.previous_rev.as_ref()
        || event
            .previous
            .as_ref()
            .is_some_and(|body| body.as_ref() != before)
    {
        return Err("revision gap, capture a new baseline");
    }
    Ok(Change::Apply)
}

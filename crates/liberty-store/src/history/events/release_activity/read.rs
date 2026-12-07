//! One bounded page of a release's activity events, as a caller may see them.
//!
//! Reuses [`super::super::release::load_release_replay`] for lifecycle
//! transitions of `_.releases.<r>` and streams bounded backward batches of
//! `versions.<r>.*` create/delete rows (`versions.rs`), merging both in
//! strict `(seq DESC, cursor_doc_id DESC)` order while enforcing `ReadAccess`
//! on both the release document and every version document.

use std::collections::HashSet;

use liberty_core::VERSIONS_PREFIX;

use super::super::release::{ReleaseTransition, ReleaseTransitionKind, load_release_replay};
use super::model::{
    ReleaseActivityEvent, ReleaseActivityKind, ReleaseEventsCursor, ReleaseEventsPage,
    ReleaseEventsRequest,
};
use super::versions::{SuppressedSeqs, VersionRow, decode_version_row, fetch_version_batch};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::{Seq, log_head};
use crate::pool::TrackedPool;

/// Minimum SQL batch size for backward version create/delete fetches.
const MIN_BATCH: usize = 32;
/// Maximum SQL batch size when scanning past filtered or suppressed rows.
const MAX_BATCH: usize = 512;

/// Reads one bounded page of release activity events for `request.release` in
/// dataset `ds`, filtered through `access` (fail-closed on both the release
/// document and every version document).
pub(crate) async fn read_release_events(
    pool: &TrackedPool,
    ds: i32,
    access: ReadAccess,
    request: &ReleaseEventsRequest,
    max_scan_rows: usize,
) -> Result<ReleaseEventsPage, StoreError> {
    let release_doc_id = request.release.document_id_text();
    if access.allows_nothing() || !access.may_allow_id(&release_doc_id) {
        return Ok(empty_page());
    }
    let head = log_head(pool, ds).await?;
    if head.get() == 0 {
        return Ok(empty_page());
    }
    let (upper_seq, upper_doc_id) = initial_bound(head, request.before.as_ref());
    if upper_seq == 0 {
        return Ok(empty_page());
    }
    let replay = load_release_replay(pool, ds, &request.release).await?;
    if !release_visible(&access, &release_doc_id, replay.last_doc.as_ref())? {
        return Ok(empty_page());
    }
    let suppressed = suppressed_seqs(&replay.transitions);
    let mut transitions = transition_events(
        replay.transitions,
        &access,
        &release_doc_id,
        upper_seq,
        &upper_doc_id,
    )?;
    let scan = ScanContext {
        pool,
        ds,
        access: &access,
        suppressed: &suppressed,
        max_scan_rows,
    };
    collect_page(&scan, request, &mut transitions, (upper_seq, upper_doc_id)).await
}

/// Checks overall release visibility: fail closed when the release document
/// was pruned (`None`) and `access` depends on the document body.
fn release_visible(
    access: &ReadAccess,
    release_doc_id: &str,
    last_doc: Option<&liberty_value::Value>,
) -> Result<bool, StoreError> {
    match last_doc {
        Some(doc) => access.allows_stored_value(release_doc_id, doc),
        None => Ok(!access.needs_body()),
    }
}

fn initial_bound(head: Seq, before: Option<&ReleaseEventsCursor>) -> (u64, String) {
    let max_seq = head.get().saturating_add(1);
    match before {
        Some(cursor) if cursor.seq.get() <= head.get() => (cursor.seq.get(), cursor.doc_id.clone()),
        _ => (max_seq, String::new()),
    }
}

fn suppressed_seqs(transitions: &[ReleaseTransition]) -> SuppressedSeqs {
    let mut adds = HashSet::new();
    let mut discards = HashSet::new();
    for tr in transitions {
        match tr.kind {
            ReleaseTransitionKind::Unarchived => {
                adds.insert(tr.seq);
            }
            ReleaseTransitionKind::Published { .. } | ReleaseTransitionKind::Archived => {
                discards.insert(tr.seq);
            }
            ReleaseTransitionKind::Created
            | ReleaseTransitionKind::Scheduled { .. }
            | ReleaseTransitionKind::Unscheduled => {}
        }
    }
    SuppressedSeqs { adds, discards }
}

fn transition_events(
    transitions: Vec<ReleaseTransition>,
    access: &ReadAccess,
    release_doc_id: &str,
    upper_seq: u64,
    upper_doc_id: &str,
) -> Result<Vec<ReleaseActivityEvent>, StoreError> {
    let mut out = Vec::with_capacity(transitions.len());
    for tr in transitions {
        let within_cursor = tr.seq.get() < upper_seq
            || (tr.seq.get() == upper_seq && release_doc_id < upper_doc_id);
        if !within_cursor || !release_visible(access, release_doc_id, tr.doc.as_ref())? {
            continue;
        }
        out.push(ReleaseActivityEvent {
            seq: tr.seq,
            txn: tr.txn,
            committed_at: tr.committed_at,
            author: tr.author,
            cursor_doc_id: release_doc_id.to_owned(),
            kind: match tr.kind {
                ReleaseTransitionKind::Created => ReleaseActivityKind::CreateRelease,
                ReleaseTransitionKind::Scheduled { publish_at, .. } => {
                    ReleaseActivityKind::ScheduleRelease { publish_at }
                }
                ReleaseTransitionKind::Unscheduled => ReleaseActivityKind::UnscheduleRelease,
                ReleaseTransitionKind::Published { .. } => ReleaseActivityKind::PublishRelease,
                ReleaseTransitionKind::Archived => ReleaseActivityKind::ArchiveRelease,
                ReleaseTransitionKind::Unarchived => ReleaseActivityKind::UnarchiveRelease,
            },
        });
    }
    Ok(out)
}

struct ScanContext<'a> {
    pool: &'a TrackedPool,
    ds: i32,
    access: &'a ReadAccess,
    suppressed: &'a SuppressedSeqs,
    max_scan_rows: usize,
}

async fn collect_page(
    scan: &ScanContext<'_>,
    request: &ReleaseEventsRequest,
    transitions: &mut Vec<ReleaseActivityEvent>,
    mut cursor: (u64, String),
) -> Result<ReleaseEventsPage, StoreError> {
    let limit = request.limit.get();
    let target = limit.saturating_add(1);
    let prefix = (
        format!("{VERSIONS_PREFIX}{}.", request.release),
        format!("{VERSIONS_PREFIX}{}/", request.release),
    );
    let mut events = Vec::with_capacity(limit);
    let mut batch_size = target.saturating_mul(2).clamp(MIN_BATCH, MAX_BATCH);
    let mut scanned = 0usize;
    let mut resume_cursor = None;

    while events.len() < target && scanned < scan.max_scan_rows {
        let fetch_limit = batch_size.min(scan.max_scan_rows - scanned);
        let rows = fetch_version_batch(
            scan.pool,
            scan.ds,
            (&prefix.0, &prefix.1),
            (cursor.0, &cursor.1),
            fetch_limit,
        )
        .await?;
        scanned = scanned.saturating_add(rows.len());
        let eof = rows.len() < fetch_limit;
        let last = rows.last().map(|r| (r.seq.get(), r.doc_id.clone()));
        let before = events.len();
        merge_batch(scan, rows, transitions, target, &mut events)?;
        if eof || events.len() >= target {
            resume_cursor = None;
            break;
        }
        let Some(next) = last else {
            resume_cursor = None;
            break;
        };
        resume_cursor = Some(ReleaseEventsCursor {
            seq: Seq::from(next.0),
            doc_id: next.1.clone(),
        });
        cursor = next;
        if events.len() == before {
            batch_size = batch_size.saturating_mul(2).min(MAX_BATCH);
        }
    }
    if resume_cursor.is_none() {
        drain_transitions(transitions, target, &mut events);
    }
    Ok(finish_page(events, limit, resume_cursor))
}

fn drain_transitions(
    transitions: &mut Vec<ReleaseActivityEvent>,
    target: usize,
    events: &mut Vec<ReleaseActivityEvent>,
) {
    while events.len() < target {
        let Some(ev) = transitions.pop() else {
            break;
        };
        events.push(ev);
    }
}

fn merge_batch(
    scan: &ScanContext<'_>,
    rows: Vec<VersionRow>,
    transitions: &mut Vec<ReleaseActivityEvent>,
    target: usize,
    out: &mut Vec<ReleaseActivityEvent>,
) -> Result<(), StoreError> {
    for row in rows {
        while out.len() < target
            && transitions.last().is_some_and(|tr| {
                (tr.seq, tr.cursor_doc_id.as_str()) > (row.seq, row.doc_id.as_str())
            })
        {
            if let Some(ev) = transitions.pop() {
                out.push(ev);
            }
        }
        if out.len() >= target {
            return Ok(());
        }
        if let Some(ev) = decode_version_row(row, scan.access, scan.suppressed)? {
            out.push(ev);
        }
    }
    Ok(())
}

fn finish_page(
    mut events: Vec<ReleaseActivityEvent>,
    limit: usize,
    scan_cap_cursor: Option<ReleaseEventsCursor>,
) -> ReleaseEventsPage {
    let has_more = events.len() > limit;
    events.truncate(limit);
    let next = if has_more {
        events.last().map(|event| ReleaseEventsCursor {
            seq: event.seq,
            doc_id: event.cursor_doc_id.clone(),
        })
    } else {
        scan_cap_cursor
    };
    ReleaseEventsPage { events, next }
}

fn empty_page() -> ReleaseEventsPage {
    ReleaseEventsPage {
        events: Vec::new(),
        next: None,
    }
}

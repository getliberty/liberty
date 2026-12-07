//! One bounded page of a document's events, as a caller may see them (EB1).
//!
//! Reads the family's per-member checkpoint right before `before` in O(k log W)
//! index-only probes (`checkpoint.sql`), loads transitions for only the
//! releases relevant to `request.id` (`release.sql`), then streams backward
//! batches of `txn_docs` (`family.sql`, `ORDER BY seq DESC LIMIT batch`) into
//! the single [`EventDeriver`], stopping as soon as `limit + 1` visible events
//! are produced (O(limit + k) rows read, never O(family writes)).

use liberty_core::{DocumentId, DocumentVariant, ReleaseId};

use super::derive::EventDeriver;
use super::family::{self, FamilyCheckpoint, RawFamilyWrite};
use super::model::{DocumentEvent, EventsPage, EventsRequest};
use super::release;
use super::state::{EventVisibility, resolve_allowed_members};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::log::{Seq, invalid, log_head};
use crate::pool::TrackedPool;

/// Minimum SQL batch size for backward family write fetches.
const MIN_BATCH: usize = 32;
/// Maximum SQL batch size when scanning past long runs of non-event updates.
const MAX_BATCH: usize = 4_096;

/// The page of events `request` asks for in dataset `ds`, as `access` may
/// see them: none for an id it may not read, and no event naming a draft
/// or version it may not read. Bounded work: O(k log W + limit) rows read.
pub(crate) async fn read_events(
    pool: &TrackedPool,
    ds: i32,
    access: ReadAccess,
    request: &EventsRequest,
    max_scan_rows: usize,
) -> Result<EventsPage, StoreError> {
    if !access.may_allow_id(&request.id.to_string()) {
        return Ok(empty_page());
    }
    let head = log_head(pool, ds).await?;
    if head.get() == 0 {
        return Ok(empty_page());
    }
    let upper = match request.before {
        Some(before) => before.get().min(head.get().saturating_add(1)),
        None => head.get().saturating_add(1),
    };
    if upper <= 1 {
        return Ok(empty_page());
    }
    let upper_i64 = i64::try_from(upper).map_err(|e| invalid("txn_seq.seq", upper, e))?;
    let published = request.id.published();
    let mut checkpoint = family::load_checkpoint(pool, ds, &published, upper_i64).await?;
    if checkpoint.is_empty() || (request.id != published && !checkpoint.contains(&request.id)) {
        return Ok(empty_page());
    }
    let allowed_docs = resolve_allowed_members(pool, ds, &access, &request.id, &checkpoint).await?;
    if let Some(allowed) = &allowed_docs
        && !allowed.contains(&request.id.to_string())
    {
        return Ok(empty_page());
    }
    let visibility = EventVisibility {
        access: &access,
        allowed: allowed_docs.as_ref(),
    };
    let needed_releases = relevant_releases(&request.id, &checkpoint, visibility);
    let transitions =
        release::load_transitions(pool, ds, &needed_releases, Seq::from(upper)).await?;
    let mut deriver = EventDeriver::new(
        request.id.clone(),
        std::mem::take(&mut checkpoint.state),
        transitions,
    );
    let scan = PageScan {
        pool,
        ds,
        visibility,
        max_scan_rows,
    };
    collect_page(&scan, request, &mut checkpoint, &mut deriver, upper_i64).await
}

struct PageScan<'a> {
    pool: &'a TrackedPool,
    ds: i32,
    visibility: EventVisibility<'a>,
    max_scan_rows: usize,
}

/// Streams backward batches into `deriver` until `limit + 1` visible events are
/// found, `scan.max_scan_rows` rows have been scanned (returning a resume
/// cursor), or the family's history is exhausted.
async fn collect_page(
    scan: &PageScan<'_>,
    request: &EventsRequest,
    checkpoint: &mut FamilyCheckpoint,
    deriver: &mut EventDeriver,
    mut cursor_seq: i64,
) -> Result<EventsPage, StoreError> {
    let limit = request.limit.get();
    let target = limit.saturating_add(1);
    let base = request.id.base();
    let mut events = Vec::with_capacity(limit);
    let mut batch_size = (target.saturating_mul(2)).clamp(MIN_BATCH, 512);
    let mut scanned = 0usize;
    let mut resume_cursor = None;
    let mut widened = false;

    while events.len() < target && scanned < scan.max_scan_rows {
        let fetch_limit = if widened {
            batch_size
        } else {
            batch_size.min(scan.max_scan_rows - scanned)
        };
        let batch_i64 =
            i64::try_from(fetch_limit).map_err(|e| invalid("events.batch", fetch_limit, e))?;
        let mut raw = family::fetch_batch(scan.pool, scan.ds, base, cursor_seq, batch_i64).await?;
        let fetched = raw.len();
        let eof = fetched < fetch_limit;
        let Some(next_cursor) = trim_boundary(&mut raw, eof)? else {
            if scanned > 0 {
                break;
            }
            // Single transaction had more rows than `fetch_limit`; widen and retry.
            batch_size = fetch_limit.saturating_mul(2).max(fetch_limit + 1);
            widened = true;
            continue;
        };
        widened = false;
        scanned = scanned.saturating_add(fetched);
        let last_seq = raw.last().map(|r| r.seq);
        let mut decoded = checkpoint.decode_batch(raw)?;
        let before_count = events.len();
        feed_batch(deriver, &mut decoded, scan.visibility, target, &mut events);
        if eof || events.len() >= target {
            resume_cursor = None;
            break;
        }
        resume_cursor = last_seq;
        cursor_seq = next_cursor;
        if events.len() == before_count {
            batch_size = batch_size.saturating_mul(2).min(MAX_BATCH);
        }
    }
    if resume_cursor.is_none() && events.len() < target {
        drain_releases(deriver, Seq::from(0), scan.visibility, target, &mut events);
    }
    Ok(finish_page(events, limit, resume_cursor))
}

/// Trims any potentially split transaction at the tail of a full batch.
/// Returns `Ok(Some(next_cursor_seq))` (always `<= old cursor_seq`), or
/// `Ok(None)` if every row in the full batch shared one `seq` so the caller
/// must widen the batch size and retry.
fn trim_boundary(raw: &mut Vec<RawFamilyWrite>, eof: bool) -> Result<Option<i64>, StoreError> {
    if eof || raw.is_empty() {
        return Ok(Some(0));
    }
    let Some(first_seq) = raw.first().map(|r| r.seq) else {
        return Ok(Some(0));
    };
    let Some(tail_seq) = raw.last().map(|r| r.seq) else {
        return Ok(Some(0));
    };
    if first_seq == tail_seq {
        return Ok(None);
    }
    while raw.last().is_some_and(|row| row.seq == tail_seq) {
        raw.pop();
    }
    // Next batch uses `seq < next_cursor`, so `tail_seq + 1` starts at `tail_seq`.
    let next = tail_seq.get().saturating_add(1);
    let next_i64 = i64::try_from(next).map_err(|e| invalid("txn_docs.seq", next, e))?;
    Ok(Some(next_i64))
}

fn feed_batch(
    deriver: &mut EventDeriver,
    decoded: &mut [family::FamilyWrite],
    visibility: EventVisibility<'_>,
    target: usize,
    out: &mut Vec<DocumentEvent>,
) {
    for txn in decoded.chunk_by_mut(|a, b| a.seq == b.seq) {
        // `family.sql` orders `seq DESC, doc_id DESC` for a pure backward
        // index-only scan; reverse multi-row chunks to restore `doc_id ASC`.
        if txn.len() > 1 {
            txn.reverse();
        }
        let Some(first) = txn.first() else {
            continue;
        };
        drain_releases(deriver, first.seq, visibility, target, out);
        if out.len() >= target {
            return;
        }
        if let Some(ev) = deriver.step_txn(txn)
            && visible(&ev, visibility)
        {
            out.push(ev);
            if out.len() >= target {
                return;
            }
        }
    }
}

fn drain_releases(
    deriver: &mut EventDeriver,
    floor_seq: Seq,
    visibility: EventVisibility<'_>,
    target: usize,
    out: &mut Vec<DocumentEvent>,
) {
    while out.len() < target {
        let Some(ev) = deriver.pop_release_above(floor_seq) else {
            break;
        };
        if visible(&ev, visibility) {
            out.push(ev);
        }
    }
}

fn visible(event: &DocumentEvent, visibility: EventVisibility<'_>) -> bool {
    event
        .kind
        .version()
        .is_none_or(|version| visibility.allows_id(&version.to_string()))
}

fn relevant_releases(
    id: &DocumentId,
    checkpoint: &FamilyCheckpoint,
    visibility: EventVisibility<'_>,
) -> Vec<ReleaseId> {
    match id.variant() {
        DocumentVariant::Draft => Vec::new(),
        DocumentVariant::Version(release) => vec![release.clone()],
        DocumentVariant::Published => checkpoint
            .releases
            .iter()
            .filter(|r| visibility.allows_id(&id.version((*r).clone()).to_string()))
            .cloned()
            .collect(),
    }
}

fn finish_page(
    mut events: Vec<DocumentEvent>,
    limit: usize,
    scan_cap_cursor: Option<Seq>,
) -> EventsPage {
    let has_more = events.len() > limit;
    events.truncate(limit);
    let next = if has_more {
        events.last().map(|event| event.seq)
    } else {
        scan_cap_cursor
    };
    EventsPage { events, next }
}

fn empty_page() -> EventsPage {
    EventsPage {
        events: Vec::new(),
        next: None,
    }
}

//! Document events from a family's writes and its releases' transitions,
//! derived from the log only (the OQ-16 default): pure.
//!
//! **One deriver ([`EventDeriver`]):** walks transactions newest-first from a
//! [`FamilyState`] checkpoint (either loaded from `checkpoint.sql` for bounded
//! paging in `read.rs`, or computed from a full write slice in
//! [`document_events`]). At each transaction, the live state after it decides
//! the family event (publish, unpublish, delete group, live create/update),
//! release transitions at or above that `seq` supply `ScheduleVersion`,
//! `UnscheduleVersion`, and `PublishCause::ReleaseSchedule`, and the state
//! steps backward through each write's `prev_rev`. O(emitted + scanned writes
//! · log k) time, O(k) state where k is the family's distinct member count.

use std::collections::BTreeMap;

use liberty_core::{DocumentId, DocumentVariant, Rev};

use super::family::{Change, FamilyWrite};
use super::model::{DocumentEvent, DocumentEventKind, PublishCause, event};
use super::release::{ReleaseTransition, ReleaseTransitionKind};
use super::state::FamilyState;
use crate::log::Seq;

/// The single incremental event deriver: consumes transactions newest-first and
/// yields [`DocumentEvent`]s newest-first.
pub(crate) struct EventDeriver {
    id: DocumentId,
    published: DocumentId,
    state: FamilyState,
    /// Release transitions sorted ascending by `seq` (popped from the back).
    releases: Vec<ReleaseTransition>,
}

impl EventDeriver {
    /// Creates a deriver for `id` starting from `state` (the family's live
    /// state right after the newest transaction to be fed) and `releases`
    /// (sorted ascending by `seq`, all strictly older than the cursor).
    pub(crate) fn new(
        id: DocumentId,
        state: FamilyState,
        releases: Vec<ReleaseTransition>,
    ) -> Self {
        let published = id.published();
        Self {
            id,
            published,
            state,
            releases,
        }
    }

    /// Pops and yields the next release event strictly newer than `floor_seq`,
    /// if any, without advancing past `floor_seq`. Call in a loop before
    /// [`Self::step_txn`] (with `floor_seq = txn_seq`) or at EOF (with
    /// `floor_seq = Seq::from(0)`) so callers can stop as soon as `limit`
    /// events are collected.
    pub(crate) fn pop_release_above(&mut self, floor_seq: Seq) -> Option<DocumentEvent> {
        while self.releases.last().is_some_and(|r| r.seq > floor_seq) {
            let Some(rel) = self.releases.pop() else {
                break;
            };
            if let Some(ev) = self.release_event(&rel) {
                return Some(ev);
            }
        }
        None
    }

    /// Derives the event (if any) for one complete transaction `txn` (all
    /// writes sharing `txn[0].seq`), consuming any release transitions at that
    /// same `seq`, and steps `self.state` backward across `txn`.
    pub(crate) fn step_txn(&mut self, txn: &[FamilyWrite]) -> Option<DocumentEvent> {
        let first = txn.first()?;
        let txn_seq = first.seq;
        let mut same_seq = Vec::new();
        while self.releases.last().is_some_and(|r| r.seq == txn_seq) {
            if let Some(rel) = self.releases.pop() {
                same_seq.push(rel);
            }
        }
        let family = family_event(&self.published, txn, &self.state.alive, &same_seq)
            .or_else(|| last_discarded(txn, &self.state.alive, self.state.published_alive));
        let emitted = shown(&self.id, &self.published, txn, family)
            .map(|kind| {
                event(
                    first.seq,
                    &first.txn,
                    first.committed_at,
                    first.author.as_ref(),
                    kind,
                )
            })
            .or_else(|| same_seq.iter().find_map(|rel| self.release_event(rel)));
        self.state.step_back(&self.published, txn);
        emitted
    }

    /// Emits a `ScheduleVersion` or `UnscheduleVersion` event when `self.id` is
    /// a live version in `rel.release`.
    fn release_event(&self, rel: &ReleaseTransition) -> Option<DocumentEvent> {
        let DocumentVariant::Version(own_release) = self.id.variant() else {
            return None;
        };
        if *own_release != rel.release {
            return None;
        }
        let (_, version_revision) = self.state.alive.get(&self.id.to_string())?.clone();
        let kind = match rel.kind {
            ReleaseTransitionKind::Scheduled { publish_at, state } => {
                DocumentEventKind::ScheduleVersion {
                    release: rel.release.clone(),
                    version: self.id.clone(),
                    version_revision,
                    state,
                    publish_at,
                }
            }
            ReleaseTransitionKind::Unscheduled => DocumentEventKind::UnscheduleVersion {
                release: rel.release.clone(),
                version: self.id.clone(),
                version_revision,
            },
            ReleaseTransitionKind::Published { .. }
            | ReleaseTransitionKind::Created
            | ReleaseTransitionKind::Archived
            | ReleaseTransitionKind::Unarchived => return None,
        };
        Some(event(
            rel.seq,
            &rel.txn,
            rel.committed_at,
            rel.author.as_ref(),
            kind,
        ))
    }
}

/// All events `id` shows over `writes` (oldest first) and `releases` (oldest
/// first), returned oldest first. Delegates to the one [`EventDeriver`].
#[cfg(test)]
pub(crate) fn document_events(id: &DocumentId, writes: &[FamilyWrite]) -> Vec<DocumentEvent> {
    document_events_with_releases(id, writes, Vec::new())
}

/// Same as [`document_events`], also merging release lifecycle transitions.
#[cfg(test)]
pub(crate) fn document_events_with_releases(
    id: &DocumentId,
    writes: &[FamilyWrite],
    mut releases: Vec<ReleaseTransition>,
) -> Vec<DocumentEvent> {
    releases.sort_by_key(|r| r.seq);
    let published = id.published();
    let final_state = FamilyState::after_all(&published, writes);
    let mut deriver = EventDeriver::new(id.clone(), final_state, releases);
    let mut events = Vec::new();
    for txn in writes.chunk_by(|a, b| a.seq == b.seq).rev() {
        while let Some(ev) = deriver.pop_release_above(txn[0].seq) {
            events.push(ev);
        }
        if let Some(ev) = deriver.step_txn(txn) {
            events.push(ev);
        }
    }
    while let Some(ev) = deriver.pop_release_above(Seq::from(0)) {
        events.push(ev);
    }
    events.reverse();
    events
}

/// The family event of one transaction (`txn`: its writes of the family;
/// `alive`: the drafts and versions that exist after it; `releases`: any
/// release transitions in the same transaction).
fn family_event(
    published: &DocumentId,
    txn: &[FamilyWrite],
    alive: &BTreeMap<String, (DocumentId, Rev)>,
    releases: &[ReleaseTransition],
) -> Option<DocumentEventKind> {
    let change = &txn.iter().find(|write| write.id == *published)?.change;
    Some(match (change, consumed(published, txn)) {
        (Change::Deleted { .. }, _) => match draft_first(alive.values(), |(id, _)| id) {
            Some((version, rev)) => DocumentEventKind::Unpublish {
                version: version.clone(),
                version_revision: rev.clone(),
            },
            None => DocumentEventKind::DeleteGroup,
        },
        (_, Some((version, rev))) => DocumentEventKind::Publish {
            cause: publish_cause(version, releases),
            version: version.clone(),
            version_revision: rev.clone(),
        },
        (Change::Created, None) => DocumentEventKind::CreateLive,
        (Change::Updated { .. }, None) => DocumentEventKind::UpdateLive,
    })
}

fn publish_cause(version: &DocumentId, releases: &[ReleaseTransition]) -> PublishCause {
    match version.variant() {
        DocumentVariant::Published | DocumentVariant::Draft => PublishCause::Document,
        DocumentVariant::Version(release_id) => {
            let scheduled = releases.iter().any(|r| {
                r.release == *release_id
                    && matches!(
                        r.kind,
                        ReleaseTransitionKind::Published {
                            from_schedule: true
                        }
                    )
            });
            if scheduled {
                PublishCause::ReleaseSchedule
            } else {
                PublishCause::Release
            }
        }
    }
}

/// The draft or version a transaction deleted (with its last `_rev`).
fn consumed<'w>(
    published: &DocumentId,
    txn: &'w [FamilyWrite],
) -> Option<(&'w DocumentId, &'w Rev)> {
    let deleted = txn.iter().filter_map(|write| match &write.change {
        Change::Deleted { last } if write.id != *published => Some((&write.id, last)),
        _ => None,
    });
    draft_first(deleted, |(id, _)| id)
}

/// A transaction that leaves the published document alone is still the
/// family's deletion when it discarded the last draft or version and
/// there is no published document (S/core/store/events/types.ts: "or when
/// discarding the last draft").
fn last_discarded(
    txn: &[FamilyWrite],
    alive: &BTreeMap<String, (DocumentId, Rev)>,
    published_alive: bool,
) -> Option<DocumentEventKind> {
    let discarded = txn
        .iter()
        .any(|write| matches!(write.change, Change::Deleted { .. }));
    (discarded && alive.is_empty() && !published_alive).then_some(DocumentEventKind::DeleteGroup)
}

/// The draft among `items`, else the first.
fn draft_first<T>(items: impl Iterator<Item = T>, id: impl Fn(&T) -> &DocumentId) -> Option<T> {
    let mut first = None;
    for item in items {
        if *id(&item).variant() == DocumentVariant::Draft {
            return Some(item);
        }
        first = first.or(Some(item));
    }
    first
}

/// The event `id` shows for a transaction with this family event.
fn shown(
    id: &DocumentId,
    published: &DocumentId,
    txn: &[FamilyWrite],
    family: Option<DocumentEventKind>,
) -> Option<DocumentEventKind> {
    if id == published {
        return family;
    }
    let own = txn.iter().find(|write| write.id == *id);
    match family {
        Some(kind) if kind.version() == Some(id) => return Some(kind),
        Some(DocumentEventKind::DeleteGroup) if own.is_some() => {
            return Some(DocumentEventKind::DeleteGroup);
        }
        _ => {}
    }
    match &own?.change {
        Change::Created => Some(DocumentEventKind::CreateVersion {
            version: id.clone(),
        }),
        Change::Deleted { last } => Some(DocumentEventKind::DeleteVersion {
            version: id.clone(),
            version_revision: last.clone(),
        }),
        Change::Updated { .. } => None,
    }
}

#[cfg(test)]
mod tests;

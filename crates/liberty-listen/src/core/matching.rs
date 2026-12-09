//! Which documents of a transaction concern one listener filter, and how
//! (`transition`): the one implementation live delivery and resume share.

use liberty_wire::Transition;

use liberty_store::{ChangeKind, GrantBoundary};

use crate::error::FilterFailure;
use crate::event::decoded::{DecodedDoc, DecodedTxn};
use crate::filter::{FilterClass, ListenFilter, transition};
use crate::spec::Visible;

/// One event of a transaction for a listener: document `index`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Match {
    pub(crate) index: usize,
    pub(crate) transition: Transition,
    /// The read-grant boundary this change crossed, if any: its raw log
    /// parts (`previousRev`, effects, mutations) are then synthesized so
    /// the denied side never shows (human review: auth).
    pub(crate) boundary: GrantBoundary,
}

/// Whether testing `filter` under `visible` needs the documents' bodies:
/// always true for a filtered read grant, otherwise everything but `*` and a
/// filter that is exactly `_id in [...]`.
pub(crate) fn needs_bodies(filter: &ListenFilter, visible: &Visible) -> bool {
    visible.needs_body()
        || !matches!(
            filter.class(),
            FilterClass::Everything | FilterClass::Ids { exact: true, .. }
        )
}

/// The transition of document `index` of `txn` for a listener seeing
/// `visible` through `filter`; `None` when it does not concern it.
/// O(1) for `*`, O(ids) for an exact id filter (when visibility needs no body),
/// one or two filter tests otherwise.
pub(crate) fn transition_of(
    filter: &ListenFilter,
    visible: &Visible,
    txn: &DecodedTxn,
    index: usize,
) -> Result<Option<Match>, FilterFailure> {
    let doc = &txn.docs[index];
    if !visible.may_allow(&doc.id, &doc.id_text) {
        return Ok(None);
    }
    if !visible.needs_body()
        && let IdOnlyOutcome::Decided(outcome) = id_only_match(filter, doc, index)
    {
        return Ok(outcome);
    }
    let bodies = doc
        .bodies()
        .ok_or_else(|| FilterFailure::MissingBodies(doc.id.clone()))?;
    let (before, after) = (
        bodies.before.as_ref().map(|body| &body.groq),
        bodies.after.as_ref().map(|body| &body.groq),
    );
    // The one read-grant check of a change (store `ReadAccess::visible_sides`,
    // as webhooks'): an ungranted side never reaches `before()`/`after()`.
    let Some(sides) = visible.access.visible_sides(&doc.id_text, before, after)? else {
        return Ok(None);
    };
    let test = |side: Option<&liberty_groq::Value>| match side {
        Some(body) => filter.matches(body, sides.before, sides.after, txn.now),
        None => Ok(false),
    };
    Ok(
        transition(test(sides.before)?, test(sides.after)?).map(|transition| Match {
            index,
            transition,
            boundary: sides.boundary,
        }),
    )
}

enum IdOnlyOutcome {
    Decided(Option<Match>),
    NeedsBody,
}

fn id_only_match(filter: &ListenFilter, doc: &DecodedDoc, index: usize) -> IdOnlyOutcome {
    match filter.class() {
        FilterClass::Everything => IdOnlyOutcome::Decided(Some(Match {
            index,
            transition: by_kind(&doc.kind),
            boundary: GrantBoundary::None,
        })),
        FilterClass::Ids { ids, exact: true } => {
            IdOnlyOutcome::Decided(ids.iter().any(|id| **id == *doc.id_text).then(|| Match {
                index,
                transition: by_kind(&doc.kind),
                boundary: GrantBoundary::None,
            }))
        }
        FilterClass::Ids { .. } | FilterClass::Types(_) | FilterClass::Unindexed => {
            IdOnlyOutcome::NeedsBody
        }
    }
}

/// Every event of `txn` for the listener, in document order.
pub(crate) fn matches_of(
    filter: &ListenFilter,
    visible: &Visible,
    txn: &DecodedTxn,
) -> Result<Vec<Match>, FilterFailure> {
    let mut found = Vec::new();
    for index in 0..txn.docs.len() {
        if let Some(matched) = transition_of(filter, visible, txn, index)? {
            found.push(matched);
        }
    }
    Ok(found)
}

/// The transition of a change for a filter that selects it whatever its
/// content: created appears, deleted disappears, else updates.
fn by_kind(kind: &ChangeKind) -> Transition {
    match kind {
        ChangeKind::Created => Transition::Appear,
        ChangeKind::Updated(_) => Transition::Update,
        ChangeKind::Deleted(_) => Transition::Disappear,
    }
}

//! `publish`: the draft or version replaces the published document and is
//! deleted. Marked references are strengthened on the way.

use liberty_core::{DocumentId, Rev};

use crate::DeleteHistory;
use crate::action::body::copy_to;
use crate::action::body::strengthen;
use crate::action::error::{IdField, at};
use crate::action::family::require_draft_or_version;
use crate::action::view::{ActionSource, Outcome, View};

/// Publishes `source` (a draft or version of `published`). Both
/// revisions are checked when given; a missing published document matches
/// no revision. `_createdAt` is the engine's rule for `createOrReplace`:
/// an existing published document keeps its own, a new one takes the
/// draft's (WP OQ-24; oracle case `action-publish-created-at`).
pub(super) fn publish<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    source: &DocumentId,
    published: &DocumentId,
    if_source_revision: Option<&Rev>,
    if_published_revision: Option<&Rev>,
) -> Outcome<(), S> {
    require_draft_or_version(IdField::DraftId, source, published).map_err(at(index))?;
    let body = view.require(index, source)?;
    for (id, expected) in [
        (source, if_source_revision),
        (published, if_published_revision),
    ] {
        view.check_revision(index, id, expected)?;
    }
    let body = match strengthen(&body) {
        Some(strengthened) => strengthened,
        None => body,
    };
    let body = copy_to(index, source, &body, published)?;
    view.replace(index, body)?;
    view.delete(source, DeleteHistory::Keep);
    Ok(())
}

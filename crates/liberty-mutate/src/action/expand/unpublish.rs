//! `unpublish` and `version.unpublish`. Unpublishing deletes the published
//! document and keeps its content as the draft when there is none.
//! Unpublishing inside a release only marks the release's version
//! `_system.delete: true`; the release removes the published document when
//! it publishes (M5).

use liberty_core::DocumentId;

use crate::DeleteHistory;
use crate::action::body::copy_to;
use crate::action::body::mark_for_unpublish;
use crate::action::error::{IdField, at};
use crate::action::family::{require_draft, require_version};
use crate::action::view::{ActionSource, Outcome, View};

/// Unpublishes `published`, which must exist, into its draft `draft`.
pub(super) fn unpublish<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    draft: &DocumentId,
    published: &DocumentId,
) -> Outcome<(), S> {
    require_draft(IdField::DraftId, draft, published).map_err(at(index))?;
    let body = view.require(index, published)?;
    view.delete(published, DeleteHistory::Keep);
    if !view.exists(draft)? {
        let body = copy_to(index, published, &body, draft)?;
        view.create(index, draft, body)?;
    }
    Ok(())
}

/// Marks `version` of `published` (which must exist) to unpublish the
/// document when its release publishes. A missing version is created from
/// the published document.
pub(super) fn version_unpublish<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    version: &DocumentId,
    published: &DocumentId,
) -> Outcome<(), S> {
    require_version(IdField::VersionId, version, published).map_err(at(index))?;
    let published_body = view.require(index, published)?;
    let body = match view.body(version)? {
        Some(body) => body,
        None => copy_to(index, published, &published_body, version)?,
    };
    let body = mark_for_unpublish(version, body).map_err(at(index))?;
    view.replace(index, body)?;
    Ok(())
}

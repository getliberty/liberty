//! `edit`: patch a draft or version. A missing one is first created as a
//! copy of the published document, so the first change to a published
//! document opens its draft.

use liberty_core::DocumentId;

use crate::ActionPatch;
use crate::action::body::copy_to;
use crate::action::error::ActionErrorKind;
use crate::action::error::{IdField, at};
use crate::action::family::require_draft_or_version;
use crate::action::view::{ActionSource, Outcome, View};

/// Patches `target` (a draft or version of `published`) with `patch`.
pub(super) fn edit<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    target: &DocumentId,
    published: &DocumentId,
    patch: &ActionPatch,
) -> Outcome<(), S> {
    require_draft_or_version(IdField::DraftId, target, published).map_err(at(index))?;
    // A guarded edit must not recreate a draft discarded since the caller read it.
    view.check_revision(index, target, patch.if_revision_id.as_ref())?;
    if !view.exists(target)? {
        let body = view
            .body(published)?
            // Neither exists: the hosted API names the published document
            // (oracle `document-actions`).
            .ok_or_else(|| {
                at(index)(ActionErrorKind::NotFound {
                    id: published.clone(),
                })
            })?;
        let body = copy_to(index, published, &body, target)?;
        view.create(index, target, body)?;
    }
    view.patch(index, target, &patch.ops)
}

//! `delete` (a whole document family) and `discard` / `version.discard`
//! (one draft or version).

use liberty_core::{DocumentId, Rev};

use crate::DeleteHistory;
use crate::action::error::ActionErrorKind;
use crate::action::error::{IdField, at};
use crate::action::family::{
    require_any_draft_or_version, require_draft_or_version, require_published,
};
use crate::action::view::{ActionSource, Outcome, View};

/// Deletes `published`, which must exist, and every draft and version in
/// `include_drafts` that exists. Any other draft or version of the document
/// that exists fails the action: a client deletes only what it has seen.
/// When nothing of the family exists (neither `published` nor any listed
/// id), the action deletes nothing, without error (oracle `document-actions`:
/// 200 `{}`). A missing `published` with a listed draft or version still
/// there keeps the refusal: the hosted answer for that is unrecorded
/// (probe `delete-published-missing-draft-exists`), and deleting the draft
/// would lose data a client may not mean to lose.
pub(super) fn delete<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    published: &DocumentId,
    include_drafts: &[DocumentId],
    history: DeleteHistory,
) -> Outcome<(), S> {
    require_published(published).map_err(at(index))?;
    for id in include_drafts {
        require_draft_or_version(IdField::IncludeDrafts, id, published).map_err(at(index))?;
    }
    if let Some(id) = view.unlisted_member(published, include_drafts) {
        return Err(at(index)(ActionErrorKind::UnlistedDraft { id }));
    }
    if !view.exists(published)? {
        for id in include_drafts {
            if view.exists(id)? {
                return Err(at(index)(ActionErrorKind::NotFound {
                    id: published.clone(),
                }));
            }
        }
        return Ok(());
    }
    view.delete(published, history);
    for id in include_drafts {
        if view.exists(id)? {
            view.delete(id, history);
        }
    }
    Ok(())
}

/// Deletes the draft or version `target`, which must exist and, when
/// `if_revision` is set, match that revision.
pub(super) fn discard<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    field: IdField,
    target: &DocumentId,
    history: DeleteHistory,
    if_revision: Option<&Rev>,
) -> Outcome<(), S> {
    require_any_draft_or_version(field, target).map_err(at(index))?;
    if !view.exists(target)? {
        return Err(at(index)(ActionErrorKind::NotFound { id: target.clone() }));
    }
    view.check_revision(index, target, if_revision)?;
    view.delete(target, history);
    Ok(())
}

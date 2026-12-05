//! Whole-document writes of a draft or version: `create` and
//! `version.create` (given whole, form A, or copied from another document,
//! form B), `replaceDraft` and `version.replace`.

use liberty_core::{DocumentId, Rev};

use crate::Document;
use crate::action::body::{copy_to, with_base};
use crate::action::error::at;
use crate::action::error::{ActionErrorKind, IdField};
use crate::action::family::{
    require_any_draft_or_version, require_draft, require_draft_or_version,
};
use crate::action::model::IfExists;
use crate::action::view::{ActionSource, Outcome, View};

/// Creates `document`, a draft or version of `published`. An existing one
/// fails the action or is left alone, as `if_exists` says.
pub(super) fn create<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    field: IdField,
    published: &DocumentId,
    document: &Document,
    if_exists: IfExists,
) -> Outcome<(), S> {
    let id = document.id();
    require_draft_or_version(field, id, published).map_err(at(index))?;
    if view.exists(id)? {
        return match if_exists {
            IfExists::Fail => Err(at(index)(ActionErrorKind::AlreadyExists { id: id.clone() })),
            IfExists::Ignore => Ok(()),
        };
    }
    view.create_document(document.clone());
    Ok(())
}

/// Creates `version` (a draft or version of `published`) as a copy of
/// `base`, which must exist and be at `if_base_revision`.
pub(super) fn copy<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    published: &DocumentId,
    base: &DocumentId,
    version: &DocumentId,
    if_base_revision: Option<&Rev>,
) -> Outcome<(), S> {
    require_draft_or_version(IdField::VersionId, version, published).map_err(at(index))?;
    let body = view.require(index, base)?;
    view.check_revision(index, base, if_base_revision)?;
    if view.exists(version)? {
        return Err(at(index)(ActionErrorKind::AlreadyExists {
            id: version.clone(),
        }));
    }
    let body = copy_to(index, base, &body, version)?;
    // `require` read it, so it exists: its revision is known.
    let body = match view.revision(base)? {
        Some(rev) => with_base(body, base, &rev),
        None => body,
    };
    view.create(index, version, body)?;
    Ok(())
}

/// Replaces (or creates) `document`, the draft of `published`;
/// it or the published document must exist.
pub(super) fn replace_draft<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    published: &DocumentId,
    document: &Document,
) -> Outcome<(), S> {
    let id = document.id();
    require_draft(IdField::AttributesId, id, published).map_err(at(index))?;
    if !view.exists(id)? && !view.exists(published)? {
        return Err(at(index)(ActionErrorKind::NotFound { id: id.clone() }));
    }
    view.replace_with(document.clone());
    Ok(())
}

/// Replaces the draft or version `document`, which must exist.
pub(super) fn version_replace<S: ActionSource>(
    view: &mut View<'_, S>,
    index: usize,
    document: &Document,
) -> Outcome<(), S> {
    let id = document.id();
    require_any_draft_or_version(IdField::DocumentId, id).map_err(at(index))?;
    if !view.exists(id)? {
        return Err(at(index)(ActionErrorKind::ReplaceTargetMissing {
            id: id.clone(),
        }));
    }
    view.replace_with(document.clone());
    Ok(())
}

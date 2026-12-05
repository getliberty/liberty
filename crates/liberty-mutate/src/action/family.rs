//! Document families: a published document, its draft and its versions
//! share one base id (`x`, `drafts.x`, `versions.<r>.x`). Actions read and
//! write within families; [`action_families`] is the set the store locks.
//! The lock contract (order, key, who takes it) is on
//! [`crate::ActionSource`].

use std::borrow::Borrow;
use std::collections::BTreeSet;

use liberty_core::{DocumentId, DocumentVariant};

use crate::action::error::{ActionErrorKind, ExpectedId, IdField};
use crate::action::model::{Action, VersionAction, VersionCreate};

/// The base id a document family shares, ordered by the base id's bytes.
/// That order is not the lock order: the store locks by its own key
/// ([`crate::ActionSource`]).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocumentFamily(String);

impl DocumentFamily {
    /// The family `id` belongs to.
    pub fn of(id: &DocumentId) -> Self {
        Self(id.base().to_owned())
    }

    /// The shared base id: the published document's id.
    pub fn base(&self) -> &str {
        &self.0
    }

    /// Whether `id` is the published document, the draft or a version of
    /// this family.
    pub fn contains(&self, id: &DocumentId) -> bool {
        id.base() == self.0
    }
}

/// Every family `actions` read or write, distinct: the store's lock set.
/// O(ids × log families); one allocation per family.
pub fn action_families(actions: &[Action]) -> BTreeSet<DocumentFamily> {
    let mut families = BTreeSet::new();
    for action in actions {
        action.for_each_id(|id| {
            if !families.contains(id.base()) {
                families.insert(DocumentFamily::of(id));
            }
        });
    }
    families
}

/// Ordered and compared as the base id's text, so a set of families is
/// searched by `&str` without building a family.
impl Borrow<str> for DocumentFamily {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl Action {
    /// Calls `visit` with every document id the action names, in its
    /// fields' order (an id may come twice).
    pub fn for_each_id<'a>(&'a self, mut visit: impl FnMut(&'a DocumentId)) {
        match self {
            Self::Create {
                published,
                document,
                ..
            }
            | Self::ReplaceDraft {
                published,
                document,
            } => {
                visit(published);
                visit(document.id());
            }
            Self::Edit {
                target, published, ..
            }
            | Self::Publish {
                source: target,
                published,
                ..
            }
            | Self::Unpublish {
                draft: target,
                published,
            } => {
                visit(published);
                visit(target);
            }
            Self::Discard { target, .. } => visit(target),
            Self::Delete {
                published,
                include_drafts,
                ..
            } => {
                visit(published);
                include_drafts.iter().for_each(visit);
            }
            Self::Version(action) => action.for_each_id(visit),
        }
    }
}

impl VersionAction {
    /// Calls `visit` with every document id the version action names.
    fn for_each_id<'a>(&'a self, mut visit: impl FnMut(&'a DocumentId)) {
        match self {
            Self::Create(VersionCreate::Document {
                published,
                document,
            }) => {
                visit(published);
                visit(document.id());
            }
            Self::Create(VersionCreate::Copy {
                published,
                base,
                version,
                ..
            }) => {
                visit(published);
                visit(base);
                visit(version);
            }
            Self::Discard { version, .. } => visit(version),
            Self::Replace { document } => visit(document.id()),
            Self::Unpublish { version, published } => {
                visit(published);
                visit(version);
            }
        }
    }
}

/// `id` must be a published id.
pub(crate) fn require_published(id: &DocumentId) -> Result<(), ActionErrorKind> {
    match id.variant() {
        DocumentVariant::Published => Ok(()),
        DocumentVariant::Draft | DocumentVariant::Version(_) => Err(ActionErrorKind::WrongId {
            field: IdField::PublishedId,
            id: id.clone(),
            expected: ExpectedId::Published,
        }),
    }
}

/// `id` must be the draft or a version of the published document
/// `published` (itself checked to be a published id).
pub(crate) fn require_draft_or_version(
    field: IdField,
    id: &DocumentId,
    published: &DocumentId,
) -> Result<(), ActionErrorKind> {
    require_published(published)?;
    let draft_or_version = matches!(
        id.variant(),
        DocumentVariant::Draft | DocumentVariant::Version(_)
    );
    if draft_or_version && id.base() == published.base() {
        return Ok(());
    }
    Err(ActionErrorKind::WrongId {
        field,
        id: id.clone(),
        expected: ExpectedId::DraftOrVersionOf(published.clone()),
    })
}

/// `id` must be a version (`versions.<release>.`) of `published`.
pub(crate) fn require_version(
    field: IdField,
    id: &DocumentId,
    published: &DocumentId,
) -> Result<(), ActionErrorKind> {
    require_published(published)?;
    if matches!(id.variant(), DocumentVariant::Version(_)) && id.base() == published.base() {
        return Ok(());
    }
    Err(ActionErrorKind::WrongId {
        field,
        id: id.clone(),
        expected: ExpectedId::VersionOf(published.clone()),
    })
}

/// `id` must be the draft of the published document `published`: the
/// `draftId` of `unpublish` and the `_id` of `replaceDraft` (WP §5.3).
/// A version there would bypass `version.unpublish`, which only marks it.
pub(crate) fn require_draft(
    field: IdField,
    id: &DocumentId,
    published: &DocumentId,
) -> Result<(), ActionErrorKind> {
    require_published(published)?;
    if matches!(id.variant(), DocumentVariant::Draft) && id.base() == published.base() {
        return Ok(());
    }
    Err(ActionErrorKind::WrongId {
        field,
        id: id.clone(),
        expected: ExpectedId::DraftOf(published.clone()),
    })
}

/// `id` must be a draft or a version of some document.
pub(crate) fn require_any_draft_or_version(
    field: IdField,
    id: &DocumentId,
) -> Result<(), ActionErrorKind> {
    require_draft_or_version(field, id, &id.published())
}

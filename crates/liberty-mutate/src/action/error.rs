//! Why an action failed. Every failure of one action carries that action's
//! index in the request ([`ActionError::Item`]), as the `items[].index` of
//! Sanity's `actionError` body (WP §5.4); the HTTP status and error type
//! for each kind are the api crate's mapping.

use std::fmt;

use liberty_core::DocumentId;

use crate::{InvalidDocument, MutationError, RevisionMismatch};

/// Expanding an actions request failed. `E` is the source's error
/// ([`crate::TxnSource::Error`]), kept as it is.
#[derive(Debug, thiserror::Error)]
pub enum ActionError<E> {
    /// Action `index` (0-based, in request order) cannot be carried out.
    #[error("action {index}: {kind}")]
    Item {
        /// The action's position in the request.
        index: usize,
        /// Why.
        kind: ActionErrorKind,
    },
    /// Reading the documents the actions need failed, while expanding
    /// (`action: None`) or while planning the mutations of action
    /// `action` ([`crate::Expansion::plan_error`]).
    #[error("reading the actions' documents failed")]
    Source {
        /// The action whose mutation was being planned, if planning.
        action: Option<usize>,
        /// What the source reported.
        #[source]
        error: E,
    },
}

impl<E> ActionError<E> {
    /// A source failure while expanding.
    pub(crate) fn expanding(error: E) -> Self {
        Self::Source {
            action: None,
            error,
        }
    }
}

/// Wraps a kind as the error of action `index`.
pub(crate) fn at<E>(index: usize) -> impl Fn(ActionErrorKind) -> ActionError<E> {
    move |kind| ActionError::Item { index, kind }
}

/// Why one action cannot be carried out.
#[derive(Debug, thiserror::Error)]
pub enum ActionErrorKind {
    /// A document the action needs does not exist (404).
    #[error("document {id} does not exist")]
    NotFound {
        /// The missing document.
        id: DocumentId,
    },
    /// `version.replace` of a draft or version that does not exist (404,
    /// with the hosted text naming its published document too).
    #[error("neither version {id} nor its published document exist")]
    ReplaceTargetMissing {
        /// The missing draft or version.
        id: DocumentId,
    },
    /// The document the action would create exists (409
    /// `documentAlreadyExistsError`).
    #[error("document {id} already exists")]
    AlreadyExists {
        /// The existing document.
        id: DocumentId,
    },
    /// An `if…RevisionId` does not match (409
    /// `documentRevisionIDDoesNotMatchError`).
    #[error("document {id} is not at the expected revision")]
    RevisionMismatch {
        /// The document whose revision differs.
        id: DocumentId,
        /// Its revision and the one the action named.
        mismatch: RevisionMismatch,
    },
    /// A delete would leave a draft or version behind that the request
    /// did not list in `includeDrafts` (409).
    #[error("document {id} exists but is not listed in includeDrafts")]
    UnlistedDraft {
        /// The unlisted draft or version.
        id: DocumentId,
    },
    /// The version to unpublish has a `_system` that is not an object, so
    /// it cannot be marked (400). `/data/mutate` stores a client-written
    /// `_system` as sent (what the reference allows there is unrecorded:
    /// decision `2026-12-05-actions-endpoint-on-store-commit`), so this
    /// is the client's data, not a broken store.
    #[error("the _system field of {id} is not an object, so it cannot be marked for unpublish")]
    SystemNotAnObject {
        /// The version.
        id: DocumentId,
    },
    /// The action names a release version id (`versions.<release>.<id>`)
    /// on an API version before they exist (`Policy::ReleaseVersions`;
    /// 400).
    #[error("{id}: release version ids (versions.*) need API version 2025-02-19 or later")]
    ReleaseVersionsUnsupported {
        /// The version id.
        id: DocumentId,
    },
    /// An id names the wrong variant or another document (400).
    #[error("{id} is not {expected}")]
    WrongId {
        /// The wire field that named it.
        field: IdField,
        /// The id given.
        id: DocumentId,
        /// What it had to be.
        expected: ExpectedId,
    },
    /// A document in the request, or one the action would write, is not
    /// a valid document (400).
    #[error("invalid document: {0}")]
    InvalidDocument(#[from] InvalidDocument),
    /// A stored document breaks an invariant of the store (500): the
    /// source returned something no write of Liberty produces.
    #[error("stored document {id} is corrupt: {fault}")]
    CorruptStored {
        /// The document.
        id: DocumentId,
        /// What is wrong with it.
        fault: StoredFault,
    },
    /// The action's patch is invalid, or cannot be applied to what an
    /// earlier action of the request wrote (400).
    #[error(transparent)]
    Patch(#[from] crate::Error),
    /// Planning the expanded transaction failed on a mutation this action
    /// produced ([`crate::Expansion::plan_error`]); the API maps its
    /// kind as for `/data/mutate`.
    #[error(transparent)]
    Mutation(Box<MutationError>),
}

/// How a stored document breaks the store's invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StoredFault {
    /// The body is not a JSON object (every write stores an object).
    #[error("its body is not an object")]
    NotAnObject,
}

impl StoredFault {
    /// This fault, found in document `id`.
    pub(crate) fn of(self, id: &DocumentId) -> ActionErrorKind {
        ActionErrorKind::CorruptStored {
            id: id.clone(),
            fault: self,
        }
    }
}

/// The wire field of an action that named an id (the hosted API's refusal
/// of a wrong id names it; the API words the text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "camelCase")]
pub enum IdField {
    /// `publishedId`.
    PublishedId,
    /// `draftId` (also what the action's `versionId` resolves to).
    DraftId,
    /// `versionId` of the version actions.
    VersionId,
    /// `includeDrafts` of `delete`.
    IncludeDrafts,
    /// `_id` of `attributes` (`create`, `replaceDraft`).
    #[strum(serialize = "attributes._id")]
    AttributesId,
    /// `_id` of `document` (`version.create`, `version.replace`).
    #[strum(serialize = "document._id")]
    DocumentId,
}

impl IdField {
    /// The field as the hosted API names it.
    pub fn wire_name(self) -> &'static str {
        self.into()
    }
}

/// What an id in an action had to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedId {
    /// A published id (no `drafts.` or `versions.` prefix).
    Published,
    /// The draft of this published document.
    DraftOf(DocumentId),
    /// The draft or a version of this published document.
    DraftOrVersionOf(DocumentId),
    /// A version (`versions.<release>.`) of this published document.
    VersionOf(DocumentId),
}

impl fmt::Display for ExpectedId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Published => f.write_str("a published document id"),
            Self::DraftOf(id) => write!(f, "the draft of {id}"),
            Self::DraftOrVersionOf(id) => write!(f, "the draft or a version of {id}"),
            Self::VersionOf(id) => write!(f, "a version of {id}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> DocumentId {
        text.parse().unwrap()
    }

    /// The description of a refused action (the API's 400 body) says what
    /// an id or field had to be.
    #[test]
    fn messages_name_what_was_expected() {
        let wrong = |expected| ActionErrorKind::WrongId {
            field: IdField::DraftId,
            id: id("drafts.b"),
            expected,
        };
        let cases = [
            (
                wrong(ExpectedId::Published),
                "drafts.b is not a published document id",
            ),
            (
                wrong(ExpectedId::DraftOf(id("a"))),
                "drafts.b is not the draft of a",
            ),
            (
                wrong(ExpectedId::DraftOrVersionOf(id("a"))),
                "drafts.b is not the draft or a version of a",
            ),
            (
                wrong(ExpectedId::VersionOf(id("a"))),
                "drafts.b is not a version of a",
            ),
        ];
        for (kind, message) in cases {
            assert_eq!(kind.to_string(), message);
        }
    }

    #[test]
    fn id_fields_keep_their_wire_names() {
        for (field, expected) in [
            (IdField::PublishedId, "publishedId"),
            (IdField::DraftId, "draftId"),
            (IdField::VersionId, "versionId"),
            (IdField::IncludeDrafts, "includeDrafts"),
            (IdField::AttributesId, "attributes._id"),
            (IdField::DocumentId, "document._id"),
        ] {
            assert_eq!(field.wire_name(), expected);
        }
    }
}

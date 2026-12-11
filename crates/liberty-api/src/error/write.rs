//! [`WriteFailure`]: why one document write was refused, as the typed error
//! object the hosted API sends (oracle fixtures `patch-missing-document`,
//! `mutate-revision-checks`, `document-actions`, `version-*`,
//! `release-lifecycle`). The one home of those texts and fields.
//!
//! The same object travels in two envelopes, chosen by
//! [`ApiError`](super::ApiError): the item of a `mutationError` (a mutation, or the
//! mutation an action wrote), and alone at `error` (an action refused before
//! it wrote).

use std::fmt;

use liberty_wire::error::codes::ErrorCode;
use liberty_wire::{ErrorValue, ErrorValueKind, LakeError};

/// The top description of a `mutationError`, before `": "` and its item's
/// description (oracle `patch-missing-document`).
pub(crate) const MUTATION_FAILED: &str = "Mutation failed";

/// The top description of an `/data/actions` refusal, before `": "` and
/// its item's description (oracle `version-discard`).
pub(crate) const TRANSACTION_FAILED: &str = "transaction failed";

/// Why one write was refused, with the hosted description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteFailure {
    kind: WriteFailureKind,
    description: String,
}

/// What a [`WriteFailure`] is about; each kind is one row of the wire error
/// table and carries the fields its body names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteFailureKind {
    /// 404 `documentNotFoundError` naming the missing document.
    NotFound {
        /// Its id, as the client named it.
        id: String,
    },
    /// 409 `documentAlreadyExistsError` naming the existing document.
    AlreadyExists {
        /// Its id.
        id: String,
    },
    /// 409 `documentRevisionIDDoesNotMatchError`.
    RevisionMismatch {
        /// The document's revision; `None` when it does not exist (no
        /// oracle case: the field is left out).
        current: Option<String>,
        /// The revision the request named.
        expected: String,
    },
    /// 409 `actionError`: a delete would leave a draft or version it did not
    /// list (no oracle case yet).
    UnlistedDraft,
    /// 400 `validationError` about `value` (a release id).
    Validation {
        /// What the error is about.
        value: String,
    },
    /// 400: the mutation cannot be applied (an invalid patch or document);
    /// its item type is `mutationError` (no oracle case yet).
    Invalid,
}

impl WriteFailure {
    /// `kind` with `description`; callers use the named constructors, so
    /// each hosted text has one home.
    fn new(kind: WriteFailureKind, description: impl Into<String>) -> Self {
        Self {
            kind,
            description: description.into(),
        }
    }

    /// Document `id` does not exist.
    pub fn not_found(id: impl fmt::Display) -> Self {
        let id = id.to_string();
        let description = format!("The document with the ID \"{id}\" was not found");
        Self::new(WriteFailureKind::NotFound { id }, description)
    }

    /// Document `id` exists.
    pub fn already_exists(id: impl fmt::Display) -> Self {
        let id = id.to_string();
        let description = format!("Document by ID \"{id}\" already exists");
        Self::new(WriteFailureKind::AlreadyExists { id }, description)
    }

    /// Document `id` is at `current` (none: missing), not at `expected`.
    pub fn revision_mismatch(
        id: impl fmt::Display,
        current: Option<String>,
        expected: impl Into<String>,
    ) -> Self {
        let expected = expected.into();
        // A missing document is at no revision: an empty one in the text.
        // Unverified: no oracle case names a revision of a missing document.
        let shown = match &current {
            Some(current) => current.as_str(),
            None => "",
        };
        let description = format!(
            "Document \"{id}\" has unexpected revision ID (\"{shown}\"), expected \"{expected}\""
        );
        Self::new(
            WriteFailureKind::RevisionMismatch { current, expected },
            description,
        )
    }

    /// `version.replace` found neither `version` nor its `published`
    /// document (oracle `version-replace`).
    pub fn replace_target_missing(
        version: impl fmt::Display,
        published: impl fmt::Display,
    ) -> Self {
        let id = version.to_string();
        let description =
            format!("No version document \"{id}\" or published document \"{published}\" exist");
        Self::new(WriteFailureKind::NotFound { id }, description)
    }

    /// A delete would leave a draft or version it did not list; the text
    /// is Liberty's (unverified: no oracle case yet).
    pub fn unlisted_draft(description: impl Into<String>) -> Self {
        Self::new(WriteFailureKind::UnlistedDraft, description)
    }

    /// Release `release` exists (oracle `release-lifecycle`).
    pub fn release_exists(release: impl fmt::Display) -> Self {
        Self::new(
            WriteFailureKind::AlreadyExists {
                id: release.to_string(),
            },
            "there is already a release with that ID",
        )
    }

    /// Release `release` refused for `description`: a `validationError`
    /// about it (oracle `release-lifecycle`).
    pub fn release_refused(release: impl fmt::Display, description: impl Into<String>) -> Self {
        Self::new(
            WriteFailureKind::Validation {
                value: release.to_string(),
            },
            description,
        )
    }

    /// Release `release` does not exist (oracle `release-lifecycle`).
    pub fn release_not_found(release: impl fmt::Display) -> Self {
        let description = format!("Release \"{release}\" was not found");
        Self::release_refused(release, description)
    }

    /// The mutation cannot be applied, for `description`.
    pub fn invalid(description: impl Into<String>) -> Self {
        Self::new(WriteFailureKind::Invalid, description)
    }

    /// What it is about.
    pub fn kind(&self) -> &WriteFailureKind {
        &self.kind
    }

    /// The hosted description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Its row of the wire error table: the code of the typed error
    /// itself (the item, inside a `mutationError`), whose status either
    /// envelope answers with.
    pub fn code(&self) -> ErrorCode {
        match self.kind {
            WriteFailureKind::NotFound { .. } => ErrorCode::DocumentNotFound,
            WriteFailureKind::AlreadyExists { .. } => ErrorCode::DocumentAlreadyExists,
            WriteFailureKind::RevisionMismatch { .. } => ErrorCode::RevisionMismatch,
            WriteFailureKind::UnlistedDraft => ErrorCode::ActionUnlistedDraft,
            WriteFailureKind::Validation { .. } => ErrorCode::Validation,
            WriteFailureKind::Invalid => ErrorCode::MutationError,
        }
    }

    /// The typed error object, with the fields its kind names.
    pub(super) fn lake_error(&self) -> LakeError {
        let mut error = LakeError {
            kind: self.code().error_type().map(str::to_owned),
            description: self.description.clone(),
            ..LakeError::default()
        };
        match &self.kind {
            WriteFailureKind::NotFound { id } | WriteFailureKind::AlreadyExists { id } => {
                error.id = Some(id.clone());
            }
            WriteFailureKind::RevisionMismatch { current, expected } => {
                error.current_revision_id.clone_from(current);
                error.expected_revision_id = Some(expected.clone());
            }
            WriteFailureKind::Validation { value } => {
                error.value = Some(ErrorValue {
                    kind: ErrorValueKind::StringValue(value.clone()),
                });
            }
            WriteFailureKind::UnlistedDraft | WriteFailureKind::Invalid => {}
        }
        error
    }
}

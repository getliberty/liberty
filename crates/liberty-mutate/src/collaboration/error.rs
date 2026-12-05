//! Typed domain errors for Comments v2 validation, anchor resolution, and
//! mutation planning.

use liberty_core::DocumentIdError;

/// Why a Comments v2 operation could not be validated or planned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommentError {
    /// Invalid comment `_id` or target `documentId`.
    #[error("invalid {field}: {source}")]
    InvalidId {
        /// Which field failed validation.
        field: &'static str,
        /// Underlying document id validation error.
        source: DocumentIdError,
    },
    /// Invalid `status` string (must be `"open"` or `"resolved"`).
    #[error("invalid comment status {0:?}: expected \"open\" or \"resolved\"")]
    InvalidStatus(String),
    /// Invalid reaction `shortName`.
    #[error(
        "invalid reaction shortName {0:?}: expected one of :-1:, :+1:, :eyes:, :heart:, :heavy_plus_sign:, :rocket:"
    )]
    InvalidReactionShortName(String),
    /// Caller supplied deprecated `range: null` together with `fieldValue`.
    #[error("range is required when fieldValue is provided")]
    RangeRequiredForFieldValue,
    /// Invalid combination of `target`, `parentCommentId`, `threadId`, or `anchor`.
    #[error("{0}")]
    InvalidInput(String),
    /// Attempting to reply to a comment that is itself a reply.
    #[error("cannot reply to a reply")]
    ReplyToReply,
    /// Reply's `parentCommentId` does not exist in the resource scope.
    #[error("Comment {0} not found")]
    ParentNotFound(String),
    /// Inline anchor requires a `path` (field) on the comment target.
    #[error("target.path is required when anchor is provided")]
    MissingFieldPath,
    /// Anchor block `_key` or UTF-16 offset could not be resolved against Portable Text.
    #[error("invalid portable-text anchor: {0}")]
    InvalidAnchor(String),
    /// Stored comment document in the collaboration store is malformed.
    #[error("stored comment {id:?} is malformed: {reason}")]
    MalformedStoredComment {
        /// Document id.
        id: String,
        /// What was missing or wrong.
        reason: String,
    },
}

//! The crate-level [`Error`]: one typed variant per way a patch can fail,
//! so callers (the HTTP layer) branch on variants, never on message text.

use std::fmt;

use liberty_core::DocumentId;

use crate::error::{ApplyFault, DmpError, LimitKind};
use crate::patch::PatchOpKind;

/// A byte range into a path string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// First byte of the offending input.
    pub start: usize,
    /// One past the last byte of the offending input.
    pub end: usize,
}

impl Span {
    pub(crate) fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

/// Everything that can go wrong while parsing paths or applying patches.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A mutator path did not tokenize or parse.
    #[error("invalid path {path:?} at {span}: {message}")]
    PathSyntax {
        /// The path as given.
        path: String,
        /// Where in `path` the problem is.
        span: Span,
        /// What is wrong, for people (the span locates it).
        message: String,
    },
    /// A `diffMatchPatch` patch string is malformed.
    #[error("invalid diffMatchPatch patch for {path:?}: {error}")]
    DiffMatchPatch {
        /// The mutator path the patch targets.
        path: String,
        /// What is wrong.
        #[source]
        error: DmpError,
    },
    /// The document is not an object with an `_id` attribute.
    #[error("cannot apply patch to document with no _id")]
    MissingDocumentId,
    /// The patch names another document than the one given. A guard
    /// against wiring mistakes: choosing documents is the store's job.
    #[error("patch targets document \"{patch_id}\", but the document has _id {document_id}")]
    DocumentIdMismatch {
        /// `id` of the patch.
        patch_id: DocumentId,
        /// `_id` of the document, as JSON.
        document_id: String,
    },
    /// The operation cannot be applied to the document as it is (the cases
    /// where `@sanity/mutator` throws while applying).
    #[error("cannot apply {} at {path:?}: {fault}", op.key())]
    Apply {
        /// The operation.
        op: PatchOpKind,
        /// The mutator path of the operation.
        path: String,
        /// What went wrong.
        #[source]
        fault: ApplyFault,
    },
    /// Reading a path with [`crate::extract`] failed.
    #[error("cannot extract {path:?}: {fault}")]
    Extract {
        /// The mutator path.
        path: String,
        /// What went wrong.
        #[source]
        fault: ApplyFault,
    },
    /// A limit was hit: the patch is too expensive, or would make the
    /// document too deep.
    #[error("{}{kind}", Located(*op, path.as_deref()))]
    Limit {
        /// The operation, if the limit was hit by one (not for a whole
        /// document checked on entry, [`crate::check_document_depth`]).
        op: Option<PatchOpKind>,
        /// The mutator path, if the limit was hit at one.
        path: Option<String>,
        /// Which limit.
        kind: LimitKind,
    },
}

/// `"cannot apply set at \"a.b\": "`, as far as it is known.
struct Located<'a>(Option<PatchOpKind>, Option<&'a str>);

impl fmt::Display for Located<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self(Some(op), Some(path)) => write!(f, "cannot apply {} at {path:?}: ", op.key()),
            Self(Some(op), None) => write!(f, "cannot apply {}: ", op.key()),
            Self(None, Some(path)) => write!(f, "at {path:?}: "),
            Self(None, None) => Ok(()),
        }
    }
}

/// Whether an error is about the patch itself or about applying it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// The patch is malformed (a bad path or `diffMatchPatch` text),
    /// whatever the document.
    Parse,
    /// The patch is well-formed but cannot be applied to this document.
    Apply,
}

impl Error {
    /// The class of the error.
    pub fn class(&self) -> ErrorClass {
        match self {
            Self::PathSyntax { .. } | Self::DiffMatchPatch { .. } => ErrorClass::Parse,
            Self::MissingDocumentId
            | Self::DocumentIdMismatch { .. }
            | Self::Apply { .. }
            | Self::Extract { .. }
            | Self::Limit { .. } => ErrorClass::Apply,
        }
    }
}

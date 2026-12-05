//! What went wrong inside an operation: the public [`ApplyFault`] and
//! [`LimitKind`], and the internal [`Fault`] the walk returns before the
//! operation and path are known.

use crate::context::LIMITS;
use crate::error::Error;
use crate::patch::PatchOpKind;
use crate::path::{Expr, to_path};

/// Which limit a patch hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LimitKind {
    /// The patch needs more than [`liberty_core::PatchLimits::max_work`] units of work.
    #[error("the patch needs more than {} units of work", LIMITS.max_work)]
    WorkBudget,
    /// A value, or the document, would nest deeper than
    /// [`liberty_value::MAX_DEPTH`] levels.
    #[error(
        "the document would nest deeper than {} levels",
        liberty_value::MAX_DEPTH
    )]
    DocumentDepth,
    /// A range expands to more than [`liberty_core::PatchLimits::max_range_indices`]
    /// indices.
    #[error("a range expands to more than {} indices", LIMITS.max_range_indices)]
    RangeSize,
}

/// Why an operation cannot be applied to the document as it is.
#[derive(Debug, thiserror::Error)]
pub enum ApplyFault {
    /// An attribute was written to or read from a value that is not an
    /// object (or array).
    #[error("unable to use an attribute of a non-object container")]
    NotAContainer,
    /// The operation does not handle this kind of path step here.
    #[error("unable to apply to target {target}")]
    UnsupportedTarget {
        /// The step, as path text.
        target: String,
    },
    /// `diffMatchPatch` names an attribute the value does not have.
    #[error("unable to apply diffMatchPatch to target {target}")]
    MissingTarget {
        /// The step, as path text.
        target: String,
    },
    /// A range or negative index was resolved against a value that is not
    /// an array.
    #[error("won't return length of non-indexable value")]
    NotAnArray,
    /// A path with no steps reached the matcher.
    #[error("the path has no step to match")]
    EmptyPath,
    /// `inc`/`dec` would make a number that is not finite
    /// ([`crate::Semantics::ContentLake`]).
    #[error("{current} + {delta} is not a finite number")]
    NotFinite {
        /// The number in the document.
        current: f64,
        /// The amount added.
        delta: f64,
    },
    /// A decimal that JavaScript's number grammar accepts did not parse as
    /// `f64` (an internal invariant violation).
    #[error("decimal {text:?} did not parse")]
    Decimal {
        /// The text.
        text: String,
        /// Why.
        #[source]
        source: std::num::ParseFloatError,
    },
    /// An array edit was refused by the value type (an internal invariant
    /// violation: ranges are computed within the array).
    #[error("array edit refused")]
    Array(#[source] liberty_value::Error),
}

/// An internal failure while matching or applying; the caller adds the
/// operation and path to turn it into an [`Error`].
#[derive(Debug)]
pub(crate) enum Fault {
    Apply(ApplyFault),
    Limit(LimitKind),
}

impl From<ApplyFault> for Fault {
    fn from(fault: ApplyFault) -> Self {
        Self::Apply(fault)
    }
}

impl From<LimitKind> for Fault {
    fn from(kind: LimitKind) -> Self {
        Self::Limit(kind)
    }
}

impl From<liberty_value::Error> for Fault {
    fn from(error: liberty_value::Error) -> Self {
        Self::Apply(ApplyFault::Array(error))
    }
}

impl Fault {
    /// A path step the operation or walk does not handle here.
    pub(crate) fn unsupported(target: &Expr) -> Self {
        Self::Apply(ApplyFault::UnsupportedTarget {
            target: to_path(target),
        })
    }

    pub(crate) fn into_error(self, op: PatchOpKind, path: &str) -> Error {
        let path = path.to_owned();
        match self {
            Self::Apply(fault) => Error::Apply { op, path, fault },
            Self::Limit(kind) => Error::Limit {
                op: Some(op),
                path: Some(path),
                kind,
            },
        }
    }

    pub(crate) fn into_extract_error(self, path: &str) -> Error {
        let path = path.to_owned();
        match self {
            Self::Apply(fault) => Error::Extract { path, fault },
            Self::Limit(kind) => Error::Limit {
                op: None,
                path: Some(path),
                kind,
            },
        }
    }
}

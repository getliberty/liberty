//! [`HeifError`]: why a HEIF header could not be read, as a header error
//! kind and as an [`ExecError`].

use super::boxes::FourCc;
use crate::exec::{ExecError, HeaderErrorKind};

/// Why a HEIF header could not be read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum HeifError {
    /// A box (or its container's next header) ends past its container.
    #[error("the `{0}` box runs past the end of its container")]
    Truncated(FourCc),
    /// A box ends before its fields do.
    #[error("the `{0}` box is too short for its fields")]
    Short(FourCc),
    /// The file breaks a rule of the format.
    #[error("{0}")]
    Malformed(&'static str),
    /// A valid structure this walker does not read.
    #[error("the `{of}` box has {what}, which is not supported")]
    Unsupported {
        /// The box.
        of: FourCc,
        /// What it has.
        what: &'static str,
    },
    /// The `meta` box is over `ImageLimits::max_heif_meta_bytes`.
    #[error("the `meta` box of {size} bytes is over the limit of {limit}")]
    MetaTooLarge {
        /// The box's size in bytes.
        size: u64,
        /// The limit in bytes.
        limit: u64,
    },
    /// More boxes than `ImageLimits::max_heif_boxes` before the facts were
    /// found.
    #[error("more than {limit} boxes")]
    TooManyBoxes {
        /// The limit.
        limit: u32,
    },
}

impl HeifError {
    /// The kind of header failure this is.
    pub(crate) fn kind(&self) -> HeaderErrorKind {
        match self {
            Self::Truncated(_) => HeaderErrorKind::Truncated,
            Self::Short(_) | Self::Malformed(_) => HeaderErrorKind::Malformed,
            Self::Unsupported { .. } | Self::MetaTooLarge { .. } | Self::TooManyBoxes { .. } => {
                HeaderErrorKind::Unsupported
            }
        }
    }
}

impl From<HeifError> for ExecError {
    /// A cap is a refused limit ([`ExecError::DecoderLimit`]); anything
    /// else an unreadable header ([`ExecError::Decode`]).
    fn from(error: HeifError) -> Self {
        match error {
            HeifError::MetaTooLarge { .. } | HeifError::TooManyBoxes { .. } => {
                Self::DecoderLimit(Box::new(error))
            }
            other => Self::Decode(Box::new(other)),
        }
    }
}

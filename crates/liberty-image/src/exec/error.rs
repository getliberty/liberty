//! Errors raised while decoding, transforming or encoding, and
//! [`HeaderError`]: why a header could not be read.

use std::error::Error;
use std::{fmt, io};

use image::{ColorType, ImageError};

use super::probe::HeifError;
use crate::encode::OutputFormat;
use crate::plan::PlanError;

/// A transform that could not be executed.
#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    /// The bytes are not an image in a supported format.
    #[error("unsupported image format")]
    UnsupportedFormat,
    /// The source exceeds the configured pixel limit (decompression-bomb guard).
    #[error("image of {width}x{height} exceeds the limit of {limit} pixels")]
    TooLarge {
        /// Source width.
        width: u32,
        /// Source height.
        height: u32,
        /// The configured pixel limit.
        limit: u64,
    },
    /// An estimated peak heap is over its budget, refused before any
    /// decoder allocates: the decode's, at the largest shrink the format
    /// allows, over the per-request decode budget (the pixel limit as 8-bit
    /// RGBA); or, from the server's compute pool, a whole render over the
    /// process-wide decode memory.
    #[error("the transform needs an estimated {needed} bytes, over the budget of {limit}")]
    MemoryLimit {
        /// The estimated peak heap, in bytes.
        needed: u64,
        /// The budget in bytes.
        limit: u64,
    },
    /// A codec refused the source on a limit it was given (dimensions,
    /// allocation, tag table size) before allocating it.
    #[error("the decoder refused the image: it exceeds a decoding limit")]
    DecoderLimit(#[source] Box<dyn Error + Send + Sync>),
    /// The image data is corrupt or truncated.
    #[error("invalid image")]
    Decode(#[source] Box<dyn Error + Send + Sync>),
    /// The parameters cannot be applied to this image.
    #[error(transparent)]
    Plan(#[from] PlanError),
    /// A pixel stage got something other than 8-bit RGB or RGBA, which
    /// `decode` guarantees (internal error).
    // `ColorType` has no `Display`; its variant name is the only description.
    #[error("unexpected pixel type {0:?}")]
    PixelType(ColorType),
    /// Converting to sRGB failed (internal error).
    #[error("colour conversion failed")]
    Color(#[source] Box<dyn Error + Send + Sync>),
    /// Resizing failed (internal error).
    #[error("resize failed")]
    Resize(#[source] Box<dyn Error + Send + Sync>),
    /// Computing a placeholder (`BlurHash`) failed.
    #[error("placeholder failed")]
    Placeholder(#[source] Box<dyn Error + Send + Sync>),
    /// Encoding the output failed.
    #[error("encoding {} failed", format.content_type())]
    Encode {
        /// The output format.
        format: OutputFormat,
        /// What went wrong.
        #[source]
        source: Box<dyn Error + Send + Sync>,
    },
}

impl ExecError {
    pub(crate) fn decode(cause: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self::Decode(cause.into())
    }

    /// An `image` codec error: a refused limit is [`Self::DecoderLimit`],
    /// anything else [`Self::Decode`].
    pub(crate) fn image(cause: ImageError) -> Self {
        match cause {
            ImageError::Limits(_) => Self::DecoderLimit(Box::new(cause)),
            other => Self::Decode(Box::new(other)),
        }
    }

    pub(crate) fn color(cause: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self::Color(cause.into())
    }

    pub(crate) fn resize(cause: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self::Resize(cause.into())
    }

    pub(crate) fn encode(
        format: OutputFormat,
        cause: impl Into<Box<dyn Error + Send + Sync>>,
    ) -> Self {
        Self::Encode {
            format,
            source: cause.into(),
        }
    }
}

/// Why the header of a decodable format could not be read.
///
/// [`AssetMeta`](super::AssetMeta) keeps it and is `Eq` and `Hash`, so the
/// codec's message is kept as text next to the typed [`HeaderErrorKind`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HeaderError {
    /// What kind of failure it was.
    pub kind: HeaderErrorKind,
    /// The codec's own description, for logs.
    pub detail: String,
}

/// The kind of a [`HeaderError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeaderErrorKind {
    /// The bytes end before the header does.
    Truncated,
    /// The header breaks the format's rules.
    Malformed,
    /// The header is valid but uses a feature the codec does not support
    /// (for example an arithmetic-coded or 12-bit JPEG).
    Unsupported,
}

impl HeaderError {
    /// The header failure behind `error`, or `None` when `error` is not one
    /// (a refused limit, an unsupported format): those are refusals, not
    /// unreadable headers, and propagate. O(1).
    pub(crate) fn of(error: &ExecError) -> Option<Self> {
        let ExecError::Decode(cause) = error else {
            return None;
        };
        Some(Self::from_cause(cause.as_ref()))
    }

    /// Classifies and describes a codec error. O(message length).
    pub(crate) fn from_cause(cause: &(dyn Error + 'static)) -> Self {
        Self {
            kind: kind_of(cause),
            detail: cause.to_string(),
        }
    }
}

/// Optional header metadata a codec could not read. The image is still
/// decoded and served, as browsers do: upright without an orientation, as
/// sRGB without a colour profile. Kept so the failure is visible (in
/// `AssetMeta` and `Decoded`), not dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct MetadataIssues {
    /// The EXIF orientation could not be read.
    pub orientation: Option<HeaderError>,
    /// The ICC profile could not be read.
    pub icc: Option<HeaderError>,
}

/// Classifies a codec error by its type: the HEIF walker's, `image`,
/// `jpeg-decoder` or I/O.
fn kind_of(cause: &(dyn Error + 'static)) -> HeaderErrorKind {
    let io = |error: &io::Error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            HeaderErrorKind::Truncated
        } else {
            HeaderErrorKind::Malformed
        }
    };
    if let Some(error) = cause.downcast_ref::<HeifError>() {
        return error.kind();
    }
    if let Some(error) = cause.downcast_ref::<ImageError>() {
        return match error {
            ImageError::IoError(error) => io(error),
            ImageError::Unsupported(_) => HeaderErrorKind::Unsupported,
            ImageError::Decoding(decoding) => {
                match decoding
                    .source()
                    .and_then(|source| source.downcast_ref::<io::Error>())
                {
                    Some(error) => io(error),
                    None => HeaderErrorKind::Malformed,
                }
            }
            _ => HeaderErrorKind::Malformed,
        };
    }
    match cause.downcast_ref::<jpeg_decoder::Error>() {
        Some(jpeg_decoder::Error::Io(error)) => io(error),
        Some(jpeg_decoder::Error::Unsupported(_)) => HeaderErrorKind::Unsupported,
        _ => match cause.downcast_ref::<io::Error>() {
            Some(error) => io(error),
            None => HeaderErrorKind::Malformed,
        },
    }
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            HeaderErrorKind::Truncated => "truncated header",
            HeaderErrorKind::Malformed => "malformed header",
            HeaderErrorKind::Unsupported => "unsupported header",
        };
        write!(f, "{kind}: {}", self.detail)
    }
}

impl Error for HeaderError {}

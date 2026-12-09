//! [`AssetError`]: every way an asset operation fails, as one typed enum.
//! `liberty-api` maps each variant onto a row of the wire error table.

use liberty_core::AssetId;
use liberty_image::exec::ExecError;
use liberty_image::metadata::SvgSizeError;
use liberty_image::params::ParamError;
use tokio::task::JoinError;

use crate::blob::BlobError;
use crate::catalog::{CatalogError, DocumentsError};
use crate::serve::ServeHeaderError;

/// Why an asset upload, lookup or transform failed.
#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    /// No asset document with this id in the dataset the request names
    /// (also when the blob exists for another dataset).
    #[error("asset not found")]
    NotFound,
    /// The upload is not something this endpoint takes.
    #[error("unsupported upload: {0}")]
    Unsupported(UnsupportedKind),
    /// The image could not be decoded or transformed (a parameter that
    /// cannot apply to it, [`ExecError::Plan`], is the client's: 400).
    #[error("invalid image: {0}")]
    InvalidImage(#[source] ExecError),
    /// A transform parameter is refused by the compat policy (strict mode).
    #[error("invalid transform parameter: {0}")]
    InvalidParams(#[from] ParamError),
    /// The dataset's assets are private and the request is anonymous.
    #[error("authentication required")]
    Unauthenticated,
    /// The upload body failed to arrive (the client went away, the
    /// connection broke, its body read deadline passed): the client's
    /// failure, not the server's; nothing was stored.
    #[error("the upload body could not be read")]
    BodyRead(#[source] std::io::Error),
    /// The upload passed its size limit while streaming.
    #[error("upload is larger than {limit} bytes")]
    TooLarge {
        /// The limit it passed, in bytes.
        limit: u64,
    },
    /// The compute pool or upload memory is full, or the service is
    /// shutting down (the pool is closed, or the runtime stopped before the
    /// work started); retry later (503).
    #[error("the asset service is busy")]
    Busy,
    /// Work on the compute pool or a cache load panicked: a bug, answered
    /// 500; the panic message is logged and kept here.
    #[error("asset work panicked: {message}")]
    Panicked {
        /// The panic's message (`"<non-string panic payload>"` when it had none).
        message: String,
    },
    /// Same SHA-1 as a stored blob, different bytes (SHA-256): refused
    /// rather than served as the other file.
    #[error("SHA-1 collision with a stored asset")]
    HashCollision,
    /// The uploaded bytes hash or sniff to a different asset id than the
    /// import provenance expected (plan M6-A1, Q5).
    #[error("asset id mismatch: expected {expected}, computed {computed}")]
    IdMismatch {
        /// The asset id named by the export archive.
        expected: AssetId,
        /// The asset id computed from the uploaded bytes.
        computed: AssetId,
    },
    /// A response header could not be built (a bug, 500).
    #[error(transparent)]
    Headers(#[from] ServeHeaderError),
    /// The caller may not read or create this asset.
    #[error("insufficient permissions")]
    Forbidden,
    /// The asset catalog failed.
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    /// The blob store failed.
    #[error(transparent)]
    Blob(#[from] BlobError),
    /// Finding or creating the asset document failed.
    #[error(transparent)]
    Documents(DocumentsError),
}

impl From<DocumentsError> for AssetError {
    /// A commit the caller's grants refuse is [`AssetError::Forbidden`]
    /// (403); every other failure stays a documents failure (500).
    fn from(error: DocumentsError) -> Self {
        match error {
            DocumentsError::Forbidden => Self::Forbidden,
            other => Self::Documents(other),
        }
    }
}

/// Which kind of upload is refused with 400.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UnsupportedKind {
    /// The request body is empty.
    #[error("empty body")]
    EmptyBody,
    /// An image upload whose bytes are no image format we read.
    #[error("unsupported image type")]
    ImageType,
}

impl AssetError {
    /// An SVG whose root gives no usable size: an image that cannot be
    /// read (422).
    pub(crate) fn svg_size(error: SvgSizeError) -> Self {
        Self::InvalidImage(ExecError::Decode(Box::new(error)))
    }

    /// The outcome of a task that did not return: a panic becomes
    /// [`AssetError::Panicked`] (logged with its message, never re-raised on
    /// the request's task); a task the runtime cancelled at shutdown never
    /// ran, so it is [`AssetError::Busy`].
    pub(crate) fn from_join(error: JoinError) -> Self {
        if !error.is_panic() {
            return Self::Busy;
        }
        let payload = error.into_panic();
        let message = if let Some(text) = payload.downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = payload.downcast_ref::<String>() {
            text.clone()
        } else {
            "<non-string panic payload>".to_owned()
        };
        tracing::error!(%message, "asset work panicked");
        Self::Panicked { message }
    }
}

//! [`AssetRefusal`]: the asset failures a client is told about, and their
//! rows of the wire error table. Texts follow Sanity's docs where they
//! quote one; the rest are unverified until the
//! image CDN reference fixtures are recorded.

use liberty_wire::error::codes::ErrorCode;

/// An asset upload or transform refused because of the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AssetRefusal {
    /// The upload body is empty.
    #[error("Request body is empty")]
    EmptyBody,
    /// An image upload that is no image type Liberty reads.
    #[error("Unsupported image type")]
    UnsupportedImageType,
    /// The caller may not create the asset.
    #[error("Insufficient permissions for this asset")]
    PermissionDenied,
    /// Same SHA-1 as a stored asset, different bytes.
    #[error("An asset with this SHA-1 and different content exists")]
    HashCollision,
    /// The upload passed its size limit.
    #[error("Upload is larger than the limit of {limit} bytes")]
    TooLarge {
        /// The limit in bytes.
        limit: u64,
    },
    /// The image cannot be decoded.
    #[error("Invalid image, could not process")]
    InvalidImage,
}

impl AssetRefusal {
    /// The row of the wire error table.
    pub fn code(self) -> ErrorCode {
        match self {
            Self::EmptyBody => ErrorCode::EmptyAssetBody,
            Self::UnsupportedImageType => ErrorCode::UnsupportedImageType,
            Self::PermissionDenied => ErrorCode::AssetPermissionDenied,
            Self::HashCollision => ErrorCode::AssetHashCollision,
            Self::TooLarge { .. } => ErrorCode::UploadTooLarge,
            Self::InvalidImage => ErrorCode::InvalidImage,
        }
    }
}

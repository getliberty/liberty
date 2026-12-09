//! [`UploadOutcome`]: what an upload produced.

use liberty_image::exec::ExecError;

use crate::catalog::Created;
use crate::document::AssetDocument;

/// The asset document an upload produced, and whether its decoded
/// metadata was left out.
#[derive(Debug)]
pub struct UploadOutcome {
    /// New bytes in this dataset: a new document; bytes it already had:
    /// its existing document, unchanged.
    pub document: Created,
    /// Set when the metadata decode was refused under the decode budget:
    /// the asset is stored with its header facts only.
    pub metadata_skipped: Option<MetadataSkipped>,
}

/// An image stored without its decoded metadata (`isOpaque`, `lqip`,
/// `blurHash`, `thumbHash`, `palette`, EXIF): the upload is not refused,
/// as Sanity stores such an image.
#[derive(Debug)]
pub struct MetadataSkipped {
    /// Why the decode was refused: [`ExecError::TooLarge`],
    /// [`ExecError::MemoryLimit`] or [`ExecError::DecoderLimit`].
    pub reason: ExecError,
}

/// An upload whose bytes are stored and whose asset document is built, or
/// found in the dataset already: what [`super::UploadService::commit`]
/// creates (or checks) through the commit path.
#[derive(Debug)]
pub struct PreparedUpload {
    pub(crate) document: AssetDocument,
    pub(crate) metadata_skipped: Option<MetadataSkipped>,
}

/// What an [`UploadService`](super::UploadService) holds at once without
/// refusing an upload as busy: a caller that keeps within it (a bulk
/// import) waits for room instead of being refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadCapacity {
    /// The memory all upload bodies share (`upload_memory_bytes`, as its
    /// gate counts it); each image holds [`image_bytes`](Self::image_bytes),
    /// each file [`file_bytes`](Self::file_bytes).
    pub memory_bytes: u64,
    /// The largest image body (`max_image_upload_bytes`).
    pub max_image_bytes: u64,
    /// The most one file body holds while it streams to the blob store
    /// (`BlobStore::PUT_STREAM_BUFFER_BYTES`, at most
    /// [`memory_bytes`](Self::memory_bytes)); each holds
    /// [`file_bytes`](Self::file_bytes).
    pub max_file_buffer_bytes: u64,
    /// Image uploads the compute pool admits at once.
    pub compute_slots: usize,
}

impl UploadCapacity {
    /// The most of [`memory_bytes`](Self::memory_bytes) an image body of
    /// `size` bytes holds while it uploads.
    pub const fn image_bytes(&self, size: u64) -> u64 {
        super::stream::buffer_bytes(size, self.max_image_bytes, self.memory_bytes)
    }

    /// The most of [`memory_bytes`](Self::memory_bytes) a file body of
    /// `size` bytes holds while it streams to the blob store.
    pub const fn file_bytes(&self, size: u64) -> u64 {
        super::stream::buffer_bytes(size, self.max_file_buffer_bytes, self.memory_bytes)
    }
}

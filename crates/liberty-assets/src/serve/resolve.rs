//! What a CDN request names ([`CdnTarget`]) and the port that resolves it
//! to an asset of one dataset ([`AssetLocator`]): the asset document
//! exists there, its project's blob is stored, and the dataset's asset
//! access mode, in one lookup. Parsing the path is `liberty_core::CdnPath`
//! (the one home of its syntax), in the API layer.

use std::future::Future;

use liberty_core::{AssetId, DatasetScope};

use crate::catalog::BlobFacts;
use crate::error::AssetError;
use liberty_store::AssetAccess;

/// The asset a CDN path (`liberty_core::CdnPath`) names, as serving
/// looks it up: the dataset scope (borrowed by the asset index, so a warm
/// hit allocates nothing), the asset id, and the percent-decoded vanity
/// name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdnTarget {
    /// The project and dataset the path names.
    pub scope: DatasetScope,
    /// The asset.
    pub asset: AssetId,
    /// The vanity file name, percent-decoded: only the download name.
    pub vanity: Option<String>,
}

/// A dataset as the CDN sees it, for one asset ([`AssetLocator::locate`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetLocation {
    /// Who may fetch the dataset's assets.
    pub access: AssetAccess,
    /// The asset, `None` when the dataset has no asset document with its
    /// id or the document's project has no stored blob for it: 404 either
    /// way, whether or not another dataset holds the bytes.
    pub asset: Option<StoredAsset>,
}

/// An asset whose document and bytes are both in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAsset {
    /// The blob (with an image's header facts).
    pub blob: BlobFacts,
    /// The document's `originalFilename`.
    pub original_filename: Option<String>,
    /// The document's `mimeType` (a file's `Content-Type`).
    pub mime_type: Option<String>,
}

/// Resolves a CDN target to an asset of one dataset.
pub trait AssetLocator: Send + Sync + 'static {
    /// The asset `asset` in the dataset `scope` names; `None` when the
    /// project or the dataset does not exist.
    fn locate(
        &self,
        scope: &DatasetScope,
        asset: &AssetId,
    ) -> impl Future<Output = Result<Option<AssetLocation>, AssetError>> + Send;
}

//! Verified asset binary synchronization for mirrored datasets.
//! Downloads bytes only from allowed source/CDN origins, verifies SHA-1 and
//! byte size against the asset document, probes image headers for CDN parity,
//! and deduplicates through `liberty_assets`.

use liberty_assets::{
    BlobStore, MirrorBlobOutcome, StoreAssetCatalog, UploadKind, has_mirror_blob, store_mirror_blob,
};
use liberty_core::{AssetId, DocumentId, Limits, ProjectId, Sha1Hex};
use serde_json::Value;

use super::client::SourceClient;
use super::{AssetSyncMode, MirrorError, redact};

/// Asset binary metadata extracted from a `sanity.imageAsset` or `sanity.fileAsset`
/// document so the mirror can verify and sync its binary bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AssetDescriptor {
    pub(crate) kind: UploadKind,
    pub(crate) url: String,
    pub(crate) sha1: Sha1Hex,
    pub(crate) size: Option<u64>,
}

/// Extracts an [`AssetDescriptor`] when `doc_type` is `sanity.imageAsset` or
/// `sanity.fileAsset` and validates `sha1hash` against the document `_id`.
pub(crate) fn extract_asset_descriptor(
    id: &DocumentId,
    doc_type: &str,
    obj: &serde_json::Map<String, Value>,
) -> Result<Option<AssetDescriptor>, MirrorError> {
    let kind = match doc_type {
        "sanity.imageAsset" => UploadKind::Image,
        "sanity.fileAsset" => UploadKind::File,
        _ => return Ok(None),
    };
    let Some(url) = obj.get("url").and_then(Value::as_str) else {
        return Ok(None);
    };
    let sha1_str = obj
        .get("sha1hash")
        .and_then(Value::as_str)
        .ok_or(MirrorError::AssetVerification("missing_sha1hash"))?;
    let sha1: Sha1Hex = sha1_str
        .parse()
        .map_err(|err| redact(err, MirrorError::AssetVerification("invalid_sha1hash")))?;
    if let Ok(parsed_id) = id.to_string().parse::<AssetId>()
        && parsed_id.sha1 != sha1
    {
        return Err(MirrorError::AssetVerification("asset_id_sha1_mismatch"));
    }
    let size = obj.get("size").and_then(Value::as_u64);
    Ok(Some(AssetDescriptor {
        kind,
        url: url.to_owned(),
        sha1,
        size,
    }))
}

/// Synchronizes asset binaries referenced by mirrored `sanity.imageAsset` and
/// `sanity.fileAsset` documents.
pub(crate) struct MirrorAssetSyncer<B: BlobStore> {
    client: SourceClient,
    blobs: Option<B>,
    catalog: StoreAssetCatalog,
    project: ProjectId,
    limits: Box<Limits>,
    mode: AssetSyncMode,
}

impl<B: BlobStore> MirrorAssetSyncer<B> {
    pub(crate) fn new(
        client: SourceClient,
        blobs: Option<B>,
        catalog: StoreAssetCatalog,
        project: ProjectId,
        limits: Box<Limits>,
        mode: AssetSyncMode,
    ) -> Self {
        Self {
            client,
            blobs,
            catalog,
            project,
            limits,
            mode,
        }
    }

    /// Ensures every asset in `assets` is verified and stored in `blobs`.
    /// Returns the number of newly stored (non-deduplicated) blobs.
    pub(crate) async fn sync_many(&self, assets: &[AssetDescriptor]) -> Result<i64, MirrorError> {
        if self.mode == AssetSyncMode::Skip || assets.is_empty() {
            return Ok(0);
        }
        let blobs = self.blobs.as_ref().ok_or_else(|| {
            MirrorError::AssetStorage(
                "blob storage must be configured to mirror assets (or pass --skip-assets)"
                    .to_owned(),
            )
        })?;
        let mut stored = 0i64;
        for asset in assets {
            if self.sync_one(blobs, asset).await? {
                stored += 1;
            }
        }
        Ok(stored)
    }

    async fn sync_one(&self, blobs: &B, asset: &AssetDescriptor) -> Result<bool, MirrorError> {
        let already = has_mirror_blob(
            &self.catalog,
            &self.project,
            asset.kind,
            &asset.sha1,
            asset.size,
        )
        .await
        .map_err(|err| MirrorError::AssetStorage(err.to_string()))?;
        if already {
            return Ok(false);
        }
        let max_bytes = match asset.kind {
            UploadKind::Image => self.limits.assets.max_image_upload_bytes,
            UploadKind::File => self.limits.assets.max_file_upload_bytes,
        };
        let (bytes, digests) = self.client.download_asset(&asset.url, max_bytes).await?;
        let outcome = store_mirror_blob(
            blobs,
            &self.catalog,
            &self.project,
            asset.kind,
            asset.sha1,
            asset.size,
            digests,
            bytes,
            &self.limits,
        )
        .await?;
        Ok(outcome == MirrorBlobOutcome::Stored)
    }
}

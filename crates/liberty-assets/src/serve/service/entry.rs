//! [`ServeService`]: construction, and a request up to the asset it
//! names (index, access, parameters); `steps` serves it.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use liberty_core::{AssetKind, Limits};
use liberty_image::compat::CompatPolicy;
use liberty_image::exec::ExecOptions;
use liberty_image::params::TransformParams;

use crate::serve::asset_index::AssetIndex;
use crate::serve::resolve::StoredAsset;
use liberty_store::AssetAccess;

use super::outcome::{ServeCounters, ServeOutcome, ServeRequest};
use super::steps::original;
use crate::blob::BlobStore;
use crate::cache::TransformCache;
use crate::compute::ComputePool;
use crate::error::AssetError;
use crate::serve::{AssetLocator, ContentSource, Naming, ServePolicy};

/// One request's stored asset, under the policy its access chose.
#[derive(Clone, Copy)]
pub(super) struct Found<'r> {
    pub(super) req: &'r ServeRequest,
    pub(super) policy: &'r ServePolicy,
    pub(super) asset: &'r StoredAsset,
    pub(super) naming: Naming<'r>,
}

/// Serving over a [`BlobStore`] and an [`AssetLocator`].
#[derive(Debug)]
pub struct ServeService<B, L> {
    pub(super) blobs: Arc<B>,
    pub(super) index: AssetIndex<L>,
    pub(super) cache: Arc<TransformCache<B>>,
    pub(super) pool: Arc<ComputePool>,
    pub(super) options: ExecOptions,
    public: ServePolicy,
    private: ServePolicy,
    pub(super) blob_reads: Arc<AtomicU64>,
}

impl<B: BlobStore, L: AssetLocator> ServeService<B, L> {
    /// A service within `limits` (`assets` and `image`) on a machine with
    /// `cores` cores, rendering on `pool` (the process's one pool, shared
    /// with uploads, so all image work has one CPU and memory budget),
    /// under the default (lenient) compat policy.
    pub fn new(
        blobs: Arc<B>,
        locator: L,
        pool: Arc<ComputePool>,
        limits: &Limits,
        cores: NonZeroUsize,
    ) -> Self {
        let assets = &limits.assets;
        Self {
            index: AssetIndex::new(locator, assets.asset_index_bytes, assets.asset_index_ttl),
            cache: Arc::new(TransformCache::new(Arc::clone(&blobs), assets, cores)),
            pool,
            options: ExecOptions {
                max_input_pixels: limits.image.max_input_pixels,
                ..ExecOptions::default()
            },
            public: ServePolicy::new(AssetAccess::Public),
            private: ServePolicy::new(AssetAccess::Private),
            blob_reads: Arc::new(AtomicU64::new(0)),
            blobs,
        }
    }

    /// This service under `compat` (strict: unknown values are 400).
    #[must_use]
    pub fn with_compat(mut self, compat: CompatPolicy) -> Self {
        self.options.compat = compat;
        self
    }

    /// Resolves `req` to a response.
    ///
    /// # Errors
    ///
    /// [`AssetError::NotFound`] (no such dataset, asset document or stored
    /// blob in it), [`AssetError::Unauthenticated`] (private assets, to a
    /// caller holding no role in the project: anonymous or a stranger),
    /// [`AssetError::InvalidParams`] and [`AssetError::InvalidImage`], and
    /// the port failures.
    pub async fn serve(&self, req: ServeRequest) -> Result<ServeOutcome, AssetError> {
        let target = &req.target;
        let location = self
            .index
            .locate(&target.scope, &target.asset)
            .await?
            .ok_or(AssetError::NotFound)?;
        let policy = match location.access {
            AssetAccess::Public => &self.public,
            AssetAccess::Private if req.identity.holds_role() => &self.private,
            AssetAccess::Private => return Err(AssetError::Unauthenticated),
        };
        let asset = location.asset.as_ref().ok_or(AssetError::NotFound)?;
        let params = TransformParams::parse_with(req.query.as_str(), &self.options.compat)?;
        let found = Found {
            req: &req,
            policy,
            asset,
            naming: Naming {
                download: params.download.as_ref(),
                vanity: target.vanity.as_deref(),
                original: asset.original_filename.as_deref(),
            },
        };
        let AssetKind::Image { .. } = target.asset.kind else {
            // A file whose document names no type is bytes of an unknown
            // type (RFC 9110 §8.3).
            let unknown = mime::APPLICATION_OCTET_STREAM.essence_str();
            let content = asset.mime_type.as_deref().unwrap_or(unknown);
            let rep = original(asset, ContentSource::Declared(content), found.naming);
            return self.stored(found, &rep).await;
        };
        self.image(found, &params).await
    }

    /// What serving has done so far.
    pub fn counters(&self) -> ServeCounters {
        ServeCounters {
            lookups: self.index.lookups(),
            blob_reads: self.blob_reads.load(Ordering::Relaxed),
            cache: self.cache.counters(),
        }
    }
}

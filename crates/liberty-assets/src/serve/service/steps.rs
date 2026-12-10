//! The steps after lookup: an image planned from its stored header facts
//! (no bytes read), a derived response (`fm=json` or a render) revalidated
//! before it is made, and the stored bytes of an original or a file.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use liberty_core::Sha256Hex;
use liberty_image::encode::{OutputFormat, SourceFormat};
use liberty_image::exec::{Action, AssetMeta, Prepared, execute, prepare};
use liberty_image::metadata::SVG_SIZE_PREFIX_BYTES;
use liberty_image::params::TransformParams;

use super::entry::{Found, ServeService};
use super::outcome::{ServeOutcome, respond, slice};
use crate::blob::{BlobBody, BlobKey, BlobStore, ByteRange};
use crate::cache::TransformKey;
use crate::catalog::{BlobFacts, CatalogError};
use crate::error::AssetError;
use crate::serve::policy::Validators;
use crate::serve::resolve::StoredAsset;
use crate::serve::{
    AssetLocator, ContentSource, Naming, Negotiation, Representation, derived_etag, original_etag,
};

/// What a derived response is made of: the prepared `fm=json`
/// description, or a render under its peak memory.
enum Make {
    Describe(Bytes),
    Render(u64),
}

impl<B: BlobStore, L: AssetLocator> ServeService<B, L> {
    /// An image: planned from its stored header facts, then served as
    /// stored, described or rendered.
    pub(super) async fn image(
        &self,
        found: Found<'_>,
        params: &TransformParams,
    ) -> Result<ServeOutcome, AssetError> {
        let blob = &found.asset.blob;
        let stored = blob.probe.as_ref().ok_or(CatalogError::MissingProbe {
            sha256: blob.sha256,
        })?;
        let meta = self.sized(blob, stored).await?;
        let meta = meta.as_ref();
        // A non-ASCII `Accept` is malformed; like an absent one it selects
        // the default format (RFC 9110 §12.5.1).
        let accept = found
            .req
            .accept
            .as_ref()
            .and_then(|value| value.to_str().ok());
        let prepared =
            prepare(params, meta, accept, &self.options).map_err(AssetError::InvalidImage)?;
        let negotiation = if prepared.varies_on_accept {
            Negotiation::ByAccept
        } else {
            Negotiation::Fixed
        };
        let (output, make) = match &prepared.action {
            Action::Passthrough => {
                let rep = Representation {
                    negotiation,
                    ..original(found.asset, ContentSource::Image(meta.format), found.naming)
                };
                return self.stored(found, &rep).await;
            }
            Action::Describe(json) => (OutputFormat::Json, Make::Describe(json.clone())),
            Action::Render {
                format, peak_bytes, ..
            } => (*format, Make::Render(*peak_bytes)),
        };
        self.derived(found, prepared, make, output, negotiation)
            .await
    }

    /// `stored`, or for an SVG whose stored probe has no size, a copy
    /// sized from the SVG's first bytes: probes stored before SVG sizing
    /// say 0 × 0 and are written once per blob, so such an SVG is sized on
    /// every request (one ranged read of at most `SVG_SIZE_PREFIX_BYTES`,
    /// O(64 KiB)); every other probe is used as stored, with no read.
    async fn sized<'m>(
        &self,
        blob: &BlobFacts,
        stored: &'m AssetMeta,
    ) -> Result<Cow<'m, AssetMeta>, AssetError> {
        if stored.format != SourceFormat::Svg || (stored.width != 0 && stored.height != 0) {
            return Ok(Cow::Borrowed(stored));
        }
        let len = blob.size.min(SVG_SIZE_PREFIX_BYTES as u64);
        let prefix = ByteRange::new(0, len);
        let head = self
            .read(&blob.sha256, prefix)
            .await?
            .into_exact_bytes(len)
            .await?;
        let mut meta = stored.clone();
        meta.size_svg(&head).map_err(AssetError::svg_size)?;
        Ok(Cow::Owned(meta))
    }

    /// A description or a render as `output`: revalidated before anything
    /// is made.
    async fn derived(
        &self,
        found: Found<'_>,
        prepared: Prepared,
        make: Make,
        output: OutputFormat,
        negotiation: Negotiation,
    ) -> Result<ServeOutcome, AssetError> {
        let key = prepared.cache_key(&found.asset.blob.sha1);
        let etag = derived_etag(&key);
        let validators = Validators {
            etag: &etag,
            last_modified: None,
            negotiation,
        };
        let req = found.req;
        if let Some(answer) = found.policy.revalidate(&req.conditional, validators) {
            return Ok(answer.into());
        }
        let bytes = match make {
            Make::Describe(json) => json,
            Make::Render(peak_bytes) => {
                let key = TransformKey::new(found.asset.blob.sha256, key);
                self.render(&found.asset.blob, key, peak_bytes, prepared)
                    .await?
            }
        };
        let rep = Representation {
            content: ContentSource::Output(output),
            etag,
            last_modified: None,
            len: bytes.len() as u64,
            negotiation,
            naming: found.naming,
        };
        let delivery = found
            .policy
            .deliver(&req.conditional, req.range.as_ref(), &rep)?;
        respond(delivery, |range| async move {
            Ok(BlobBody::Bytes(slice(bytes, range)?))
        })
        .await
    }

    /// Answers with the stored blob, reading only the range sent.
    pub(super) async fn stored(
        &self,
        found: Found<'_>,
        rep: &Representation<'_>,
    ) -> Result<ServeOutcome, AssetError> {
        let req = found.req;
        let delivery = found
            .policy
            .deliver(&req.conditional, req.range.as_ref(), rep)?;
        let sha256 = &found.asset.blob.sha256;
        respond(delivery, |range| self.read(sha256, range)).await
    }

    async fn read(
        &self,
        sha256: &Sha256Hex,
        range: Option<ByteRange>,
    ) -> Result<BlobBody, AssetError> {
        self.blob_reads.fetch_add(1, Ordering::Relaxed);
        Ok(self.blobs.get(&BlobKey::blob(sha256), range).await?)
    }

    /// The render `prepared` of `blob`, under `key`, from the transform cache. On a miss
    /// the compute pool admits the render first, charging its `peak_bytes`
    /// and the source's size (held in memory while it renders), and only
    /// then is the source read: a shed render reads nothing.
    async fn render(
        &self,
        blob: &BlobFacts,
        key: TransformKey,
        peak_bytes: u64,
        prepared: Prepared,
    ) -> Result<Bytes, AssetError> {
        let source = blob.sha256;
        let size = blob.size;
        let weight = peak_bytes.saturating_add(size);
        let (blobs, pool) = (Arc::clone(&self.blobs), Arc::clone(&self.pool));
        let reads = Arc::clone(&self.blob_reads);
        let load = move || async move {
            let admitted = pool.admit(weight).await?;
            reads.fetch_add(1, Ordering::Relaxed);
            let bytes = blobs.get(&BlobKey::blob(&source), None).await?;
            let bytes = bytes.into_exact_bytes(size).await?;
            let rendered = admitted.run(move || execute(&bytes, &prepared)).await?;
            rendered.map_err(AssetError::InvalidImage)
        };
        Ok(self.cache.get_or_render(&key, load).await?.bytes)
    }
}

/// The stored bytes of `asset` as `content`.
pub(super) fn original<'a>(
    asset: &StoredAsset,
    content: ContentSource<'a>,
    naming: Naming<'a>,
) -> Representation<'a> {
    Representation {
        content,
        etag: original_etag(&asset.blob.sha1),
        last_modified: None,
        len: asset.blob.size,
        negotiation: Negotiation::Fixed,
        naming,
    }
}

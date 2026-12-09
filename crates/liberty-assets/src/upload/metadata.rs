//! Upload metadata on the compute pool, under the decode budget
//! ([`image_metadata`]).

use bytes::Bytes;
use liberty_image::exec::{AssetMeta, ExecError};
use liberty_image::metadata::{ImageMetadata, MetadataWants, decode_cost, extract};

use crate::compute::ComputePool;
use crate::error::AssetError;

/// The decoded metadata, or why its decode was refused for size (the
/// upload is then stored with the header facts only).
pub(super) type Extracted = Result<ImageMetadata, ExecError>;

/// Runs `metadata::extract` on `pool`, holding the decode's estimated peak
/// heap from the decode memory while it runs. A decode refused for size
/// (over the pixel limit, the per-request budget, the whole pool's memory,
/// or a codec limit) is `Ok(Err(reason))`; any other decode failure is
/// [`AssetError::InvalidImage`] (422); a full pool is
/// [`AssetError::Busy`].
pub(super) async fn image_metadata(
    pool: &ComputePool,
    probe: &AssetMeta,
    bytes: Bytes,
    wants: MetadataWants,
    max_input_pixels: u64,
) -> Result<Extracted, AssetError> {
    let cost = match decode_cost(probe, max_input_pixels) {
        Ok(cost) => cost,
        Err(reason) if refused_for_size(&reason) => return Ok(Err(reason)),
        Err(other) => return Err(AssetError::InvalidImage(other)),
    };
    let probe = probe.clone();
    let ran = pool
        .run(cost.peak_bytes, move || {
            extract(&bytes, &probe, wants, max_input_pixels)
        })
        .await;
    match ran {
        Ok(Ok(metadata)) => Ok(Ok(metadata)),
        Ok(Err(reason)) | Err(AssetError::InvalidImage(reason)) if refused_for_size(&reason) => {
            Ok(Err(reason))
        }
        Ok(Err(other)) => Err(AssetError::InvalidImage(other)),
        Err(other) => Err(other),
    }
}

/// A refusal for size: Sanity stores such an image, so it never fails the
/// upload.
const fn refused_for_size(error: &ExecError) -> bool {
    matches!(
        error,
        ExecError::TooLarge { .. } | ExecError::MemoryLimit { .. } | ExecError::DecoderLimit(_)
    )
}

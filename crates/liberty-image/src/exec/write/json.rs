//! `fm=json`: describe the source from its header facts, without pixels.

use crate::exec::AssetMeta;

/// JSON metadata for `fm=json`, in imgix's key style (Sanity's pipeline
/// descends from imgix; the exact keys are unverified: settle with fixture
/// `fm-json-keys`).
pub(crate) fn describe(meta: &AssetMeta) -> Vec<u8> {
    let value = serde_json::json!({
        "PixelWidth": meta.width,
        "PixelHeight": meta.height,
        "Frames": (!meta.animated).then_some(1),
        "HasAlpha": meta.has_alpha,
        "Content-Type": meta.format.content_type(),
        "Content-Length": meta.byte_len.to_string(),
    });
    value.to_string().into_bytes()
}

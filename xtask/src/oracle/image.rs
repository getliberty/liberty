//! [`ImageSummary`]: what a fixture keeps of an image answer (the image CDN's
//! output): its size, its dimensions and a content hash, never its bytes.

use anyhow::Context as _;
use liberty_image::exec::AssetMeta;
use sha2::{Digest as _, Sha256};

/// An image answer in fixture form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImageSummary {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bytes: usize,
    /// SHA-256 of the bytes, hex: two answers with the same hash are the same image.
    pub(crate) sha256: String,
}

impl ImageSummary {
    /// The summary of `bytes`; an error when no image header can be read.
    pub(crate) fn of(bytes: &[u8]) -> anyhow::Result<Self> {
        let meta = AssetMeta::probe(bytes).context("reading the image header")?;
        anyhow::ensure!(
            meta.format.is_decodable() && meta.unreadable_header.is_none(),
            "the answer is not an image this recorder can size ({:?})",
            meta.format
        );
        Ok(Self {
            width: meta.width,
            height: meta.height,
            bytes: bytes.len(),
            sha256: hex::encode(Sha256::digest(bytes)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::ImageSummary;

    #[test]
    fn an_image_is_summarized_by_its_size_dimensions_and_hash() {
        let bytes = include_bytes!("../../../conformance/fixtures/oracle/inputs/focal-400x200.jpg");
        let summary = ImageSummary::of(bytes).expect("a JPEG");
        assert_eq!((summary.width, summary.height), (400, 200));
        assert_eq!(summary.bytes, bytes.len());
        assert_eq!(summary.sha256.len(), 64);
        assert_ne!(
            ImageSummary::of(&bytes[..bytes.len() - 1])
                .expect("a JPEG")
                .sha256,
            summary.sha256
        );
    }

    #[test]
    fn bytes_that_are_no_image_are_an_error() {
        assert!(ImageSummary::of(b"not an image").is_err());
    }
}

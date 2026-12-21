//! Upload metadata peak heap: a whole `extract` (decode, thumbnail resize,
//! placeholders) stays within the `decode_cost` the server holds for it.

use image::{DynamicImage, ImageFormat};
use liberty_image::exec::AssetMeta;
use liberty_image::metadata::{MetadataWants, decode_cost, extract};

use super::meter::peak_heap_during;
use super::peak::noisy;
use crate::fixtures::encoded;

#[test]
fn metadata_stays_within_its_estimate() {
    let rgb = DynamicImage::ImageRgb8(noisy(1600, 1200));
    let rgba = DynamicImage::ImageRgba8(rgb.to_rgba8());
    for (name, image, format) in [
        ("RGBA PNG", &rgba, ImageFormat::Png),
        ("RGB PNG", &rgb, ImageFormat::Png),
        ("RGB JPEG", &rgb, ImageFormat::Jpeg),
    ] {
        let bytes = encoded(image, format);
        let meta = AssetMeta::probe(&bytes).unwrap();
        let estimate = decode_cost(&meta, u64::MAX).unwrap().peak_bytes;
        let wants = MetadataWants::default();
        let (extracted, peak) = peak_heap_during(|| extract(&bytes, &meta, wants, u64::MAX));
        extracted.unwrap();
        let peak = u64::try_from(peak).unwrap();
        assert!(
            peak <= estimate,
            "{name}: peak {peak} > estimate {estimate}"
        );
    }
}

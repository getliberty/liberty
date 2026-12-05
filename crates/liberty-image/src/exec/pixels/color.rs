//! Colour management: convert pixels in an embedded ICC profile to sRGB
//! (`moxcms`, pure Rust). Runs after resizing, on the small image:
//! O(output pixels) time, in place, no allocation besides the transform.

use image::DynamicImage;
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

use crate::exec::ExecError;

/// What happened to the pixels' colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Conversion {
    /// The pixels were converted from the profile to sRGB.
    Converted,
    /// The profile is unparseable, not an RGB profile (gray or CMYK: the
    /// decoder already produced plain RGB) or not supported by `moxcms`.
    /// The pixels are taken as sRGB, as browsers do with such profiles.
    Ignored,
}

/// The parsed profile, if it describes RGB pixels. O(profile bytes).
pub(crate) fn rgb_profile(icc: &[u8]) -> Option<ColorProfile> {
    ColorProfile::new_from_slice(icc)
        .ok()
        .filter(|profile| profile.color_space == DataColorSpace::Rgb)
}

/// Converts `image` from the `icc` profile to sRGB in place.
pub(crate) fn to_srgb(image: &mut DynamicImage, icc: &[u8]) -> Result<Conversion, ExecError> {
    let Some(source) = rgb_profile(icc) else {
        return Ok(Conversion::Ignored);
    };
    let (layout, pixels) = match image {
        DynamicImage::ImageRgb8(buffer) => (Layout::Rgb, &mut **buffer),
        DynamicImage::ImageRgba8(buffer) => (Layout::Rgba, &mut **buffer),
        other => {
            return Err(ExecError::PixelType(other.color()));
        }
    };
    let srgb = ColorProfile::new_srgb();
    let Ok(transform) =
        source.create_in_place_transform_8bit(layout, &srgb, TransformOptions::default())
    else {
        return Ok(Conversion::Ignored);
    };
    transform.transform(pixels).map_err(ExecError::color)?;
    Ok(Conversion::Converted)
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    #[test]
    fn display_p3_red_becomes_out_of_gamut_clipped_srgb_red() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let mut image = DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 2, Rgb([200, 30, 30])));
        assert_eq!(to_srgb(&mut image, &p3).unwrap(), Conversion::Converted);
        let [r, g, b] = image.as_rgb8().unwrap().get_pixel(0, 0).0;
        // P3 red is more saturated than sRGB can express: red rises, green falls.
        assert!(r > 200 && g < 30 && b <= 40, "{r} {g} {b}");
    }

    #[test]
    fn garbage_and_gray_profiles_are_ignored() {
        let mut image = DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, Rgb([1, 2, 3])));
        assert_eq!(
            to_srgb(&mut image, b"not a profile").unwrap(),
            Conversion::Ignored
        );
        let gray = ColorProfile::new_gray_with_gamma(2.2).encode().unwrap();
        assert_eq!(to_srgb(&mut image, &gray).unwrap(), Conversion::Ignored);
        assert_eq!(image.as_rgb8().unwrap().get_pixel(0, 0).0, [1, 2, 3]);
    }
}

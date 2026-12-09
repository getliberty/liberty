//! `sanity.imageMetadata` as a document value ([`metadata_value`]): key
//! order, the `_type`s Studio's schema names, and the `exif`/`image`
//! shape. O(fields): every input is already bounded (a ≤ 128 px palette,
//! at most the EXIF block's tags).

use liberty_image::metadata::{
    Dimensions, ExifTags, ExifValue, GeoPoint, ImageMetadata, Palette, Swatch,
};
use liberty_value::{Object, Value};

/// What an upload knows about an image's pixels.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ImageFacts<'a> {
    /// The decoded metadata (`metadata::extract`).
    Decoded(&'a ImageMetadata),
    /// Header facts only: the decode was refused under the budget, or the
    /// format is never rasterised (SVG). No `isOpaque`, placeholders,
    /// palette or EXIF.
    Header {
        /// The dimensions.
        dimensions: Dimensions,
        /// The pixel format has an alpha channel.
        has_alpha: bool,
    },
}

/// The `metadata` object of an image asset document.
pub(crate) fn metadata_value(facts: ImageFacts<'_>) -> Value {
    let mut out = Object::builder();
    out.insert("_type", "sanity.imageMetadata".into());
    match facts {
        ImageFacts::Header {
            dimensions,
            has_alpha,
        } => {
            out.insert("dimensions", dimensions_value(dimensions));
            out.insert("hasAlpha", has_alpha.into());
        }
        ImageFacts::Decoded(meta) => {
            out.insert("dimensions", dimensions_value(meta.dimensions));
            out.insert("hasAlpha", meta.has_alpha.into());
            out.insert("isOpaque", meta.is_opaque.into());
            let texts = [
                ("lqip", &meta.lqip),
                ("blurHash", &meta.blur_hash),
                ("thumbHash", &meta.thumb_hash),
            ];
            for (key, text) in texts {
                if let Some(text) = text {
                    out.insert(key, text.as_str().into());
                }
            }
            if let Some(palette) = &meta.palette {
                out.insert("palette", palette_value(palette));
            }
            if let Some(exif) = &meta.exif {
                out.insert("exif", tags_value("sanity.imageExifMetadata", exif));
            }
            if let Some(image) = &meta.image {
                out.insert("image", tags_value("sanity.imageExifTags", image));
            }
            if let Some(location) = meta.location {
                out.insert("location", location_value(location));
            }
        }
    }
    out.build().into()
}

fn dimensions_value(dimensions: Dimensions) -> Value {
    let mut out = Object::builder();
    out.insert("_type", "sanity.imageDimensions".into());
    out.insert("width", dimensions.width.into());
    out.insert("height", dimensions.height.into());
    out.insert("aspectRatio", dimensions.aspect_ratio.into());
    out.build().into()
}

/// The swatches in Sanity's key order (alphabetical), each only when found.
fn palette_value(palette: &Palette) -> Value {
    let swatches = [
        ("darkMuted", &palette.dark_muted),
        ("darkVibrant", &palette.dark_vibrant),
        ("dominant", &palette.dominant),
        ("lightMuted", &palette.light_muted),
        ("lightVibrant", &palette.light_vibrant),
        ("muted", &palette.muted),
        ("vibrant", &palette.vibrant),
    ];
    let mut out = Object::builder();
    out.insert("_type", "sanity.imagePalette".into());
    for (key, swatch) in swatches {
        if let Some(swatch) = swatch {
            out.insert(key, swatch_value(swatch));
        }
    }
    out.build().into()
}

fn swatch_value(swatch: &Swatch) -> Value {
    let mut out = Object::builder();
    out.insert("_type", "sanity.imagePaletteSwatch".into());
    out.insert("background", swatch.background.as_str().into());
    out.insert("foreground", swatch.foreground.as_str().into());
    out.insert("population", swatch.population.into());
    out.insert("title", swatch.title.as_str().into());
    out.build().into()
}

/// `exif` or `image`: `_type`, then the tags in file order.
fn tags_value(type_name: &str, tags: &ExifTags) -> Value {
    let mut out = Object::builder();
    out.insert("_type", type_name.into());
    for (name, value) in tags.iter() {
        out.insert(name, exif_value(value));
    }
    out.build().into()
}

fn exif_value(value: &ExifValue) -> Value {
    match value {
        ExifValue::Null => Value::Null,
        // EXIF integers are at most 32 bits wide: exact in an `f64`.
        #[expect(
            clippy::cast_precision_loss,
            reason = "EXIF integers are at most 32 bits wide"
        )]
        ExifValue::Int(int) => (*int as f64).into(),
        ExifValue::Float(float) => (*float).into(),
        ExifValue::Text(text) => text.as_str().into(),
        ExifValue::DateTime(date) => date.to_string().into(),
        ExifValue::List(items) => Value::from(
            items
                .iter()
                .map(exif_value)
                .collect::<liberty_value::Array>(),
        ),
    }
}

fn location_value(point: GeoPoint) -> Value {
    let mut out = Object::builder();
    out.insert("_type", "geopoint".into());
    out.insert("lat", point.lat.into());
    out.insert("lng", point.lng.into());
    if let Some(alt) = point.alt {
        out.insert("alt", alt.into());
    }
    out.build().into()
}

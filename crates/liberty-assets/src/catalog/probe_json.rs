//! The stored form of an image's header facts ([`AssetMeta`]) in the
//! catalog's `probe` column: versioned JSON, written once by a blob's first
//! claim and read back by every lookup that plans a transform.
//!
//! The private `*V1` types below are the layout's one spelling: serde
//! derives both directions from them, and each conversion to or from the
//! image crate's types is an exhaustive match, so a new format or coding is
//! a compile error here until the layout covers it. Decoding is strict: an
//! unknown field, value or version is a typed [`ProbeError`], never a
//! guess. O(fields), one pass over the text.
//!
//! Deploy rule (decision 2026-12-04-assets-probe-serde-mirror): a layout
//! change bumps `v` and ships reader-first; no rollback below the first
//! release that reads the newest version written.

use liberty_image::encode::SourceFormat;
use liberty_image::exec::{
    AssetMeta, Coding, HeaderError, HeaderErrorKind, McuShape, MetadataIssues, PixelLayout,
};
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};

/// The layout version this module writes and reads.
const VERSION: u64 = 1;

/// Why a stored probe could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    /// Not the layout: not JSON, not an object, or a field missing, unknown
    /// or with a value this layout never writes.
    #[error("not a probe: {0}")]
    Json(#[from] serde_json::Error),
    /// Written by another layout version.
    #[error("probe layout version {0:?}, this build reads {VERSION}")]
    Version(Option<u64>),
}

/// `meta` as the stored JSON text.
pub(super) fn encode(meta: &AssetMeta) -> Result<Box<RawValue>, ProbeError> {
    Ok(to_raw_value(&ProbeV1::from(meta))?)
}

/// The header facts stored as `raw`.
pub(super) fn decode(raw: &RawValue) -> Result<AssetMeta, ProbeError> {
    match serde_json::from_str::<ProbeV1>(raw.get()) {
        Ok(probe) if probe.v == VERSION => Ok(probe.into()),
        Ok(probe) => Err(ProbeError::Version(Some(probe.v))),
        // Only on a failure: was it written by another version? Otherwise
        // the layout error is the one to report.
        Err(error) => match serde_json::from_str::<Versioned>(raw.get()) {
            Ok(Versioned { v }) if v != Some(VERSION) => Err(ProbeError::Version(v)),
            Ok(_) | Err(_) => Err(ProbeError::Json(error)),
        },
    }
}

/// Only the version of any layout.
#[derive(Deserialize)]
struct Versioned {
    v: Option<u64>,
}

/// Layout 1, in its stored field order.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProbeV1 {
    v: u64,
    format: FormatV1,
    width: u32,
    height: u32,
    has_alpha: bool,
    animated: bool,
    frames: u32,
    channels: u8,
    bit_depth: u8,
    coding: CodingV1,
    byte_len: u64,
    unreadable_header: Option<HeaderErrorV1>,
    orientation_issue: Option<HeaderErrorV1>,
    icc_issue: Option<HeaderErrorV1>,
}

impl From<&AssetMeta> for ProbeV1 {
    fn from(meta: &AssetMeta) -> Self {
        let AssetMeta {
            format,
            width,
            height,
            has_alpha,
            animated,
            frames,
            layout,
            byte_len,
            unreadable_header,
            issues: MetadataIssues { orientation, icc },
        } = meta;
        let issue = |error: &Option<HeaderError>| error.as_ref().map(HeaderErrorV1::from);
        Self {
            v: VERSION,
            format: (*format).into(),
            width: *width,
            height: *height,
            has_alpha: *has_alpha,
            animated: *animated,
            frames: *frames,
            channels: layout.channels,
            bit_depth: layout.bit_depth,
            coding: layout.coding.into(),
            byte_len: *byte_len,
            unreadable_header: issue(unreadable_header),
            orientation_issue: issue(orientation),
            icc_issue: issue(icc),
        }
    }
}

impl From<ProbeV1> for AssetMeta {
    fn from(probe: ProbeV1) -> Self {
        Self {
            format: probe.format.into(),
            width: probe.width,
            height: probe.height,
            has_alpha: probe.has_alpha,
            animated: probe.animated,
            frames: probe.frames,
            layout: PixelLayout {
                channels: probe.channels,
                bit_depth: probe.bit_depth,
                coding: probe.coding.into(),
            },
            byte_len: probe.byte_len,
            unreadable_header: probe.unreadable_header.map(HeaderError::from),
            issues: MetadataIssues {
                orientation: probe.orientation_issue.map(HeaderError::from),
                icc: probe.icc_issue.map(HeaderError::from),
            },
        }
    }
}

/// A unit-only enum of the layout that mirrors `$real` variant for
/// variant, with its serde spelling and both conversions from one list.
macro_rules! mirror {
    ($(#[$meta:meta])* enum $name:ident = $real:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Serialize, Deserialize)]
        $(#[$meta])*
        enum $name { $($variant),+ }

        impl From<$real> for $name {
            fn from(value: $real) -> Self {
                match value { $($real::$variant => Self::$variant),+ }
            }
        }

        impl From<$name> for $real {
            fn from(value: $name) -> Self {
                match value { $($name::$variant => Self::$variant),+ }
            }
        }
    };
}

mirror! {
    #[serde(rename_all = "lowercase")]
    enum FormatV1 = SourceFormat { Jpeg, Png, Webp, Gif, Tiff, Svg, Avif, Heic, Other }
}

mirror! {
    #[serde(rename_all = "lowercase")]
    enum HeaderKindV1 = HeaderErrorKind { Truncated, Malformed, Unsupported }
}

/// How the pixels are coded; a JPEG's MCU is `[width, height, blocks]`.
/// Field-less codings are `{}` variants: serde checks unknown fields only
/// on struct variants.
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum CodingV1 {
    Plain {},
    JpegSequential { mcu: [u8; 3] },
    JpegProgressive { mcu: [u8; 3] },
    JpegLossless {},
    WebpLossy {},
    WebpLossless {},
    WebpAnimated {},
    Gif { largest_frame: u64 },
}

impl From<Coding> for CodingV1 {
    fn from(coding: Coding) -> Self {
        let mcu = |shape: McuShape| [shape.width, shape.height, shape.blocks];
        match coding {
            Coding::Plain => Self::Plain {},
            Coding::JpegSequential(shape) => Self::JpegSequential { mcu: mcu(shape) },
            Coding::JpegProgressive(shape) => Self::JpegProgressive { mcu: mcu(shape) },
            Coding::JpegLossless => Self::JpegLossless {},
            Coding::WebpLossy => Self::WebpLossy {},
            Coding::WebpLossless => Self::WebpLossless {},
            Coding::WebpAnimated => Self::WebpAnimated {},
            Coding::Gif { largest_frame } => Self::Gif { largest_frame },
        }
    }
}

impl From<CodingV1> for Coding {
    fn from(coding: CodingV1) -> Self {
        let shape = |[width, height, blocks]: [u8; 3]| McuShape {
            width,
            height,
            blocks,
        };
        match coding {
            CodingV1::Plain {} => Self::Plain,
            CodingV1::JpegSequential { mcu } => Self::JpegSequential(shape(mcu)),
            CodingV1::JpegProgressive { mcu } => Self::JpegProgressive(shape(mcu)),
            CodingV1::JpegLossless {} => Self::JpegLossless,
            CodingV1::WebpLossy {} => Self::WebpLossy,
            CodingV1::WebpLossless {} => Self::WebpLossless,
            CodingV1::WebpAnimated {} => Self::WebpAnimated,
            CodingV1::Gif { largest_frame } => Self::Gif { largest_frame },
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeaderErrorV1 {
    kind: HeaderKindV1,
    detail: String,
}

impl From<&HeaderError> for HeaderErrorV1 {
    fn from(error: &HeaderError) -> Self {
        Self {
            kind: error.kind.into(),
            detail: error.detail.clone(),
        }
    }
}

impl From<HeaderErrorV1> for HeaderError {
    fn from(error: HeaderErrorV1) -> Self {
        Self {
            kind: error.kind.into(),
            detail: error.detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_image::encode::SourceFormat;
    use liberty_image::exec::{
        AssetMeta, Coding, HeaderError, HeaderErrorKind, McuShape, MetadataIssues, PixelLayout,
    };
    use serde_json::value::RawValue;

    use super::{ProbeError, decode, encode};

    fn round_trip(meta: &AssetMeta) -> AssetMeta {
        decode(&encode(meta).unwrap()).unwrap()
    }

    fn png() -> AssetMeta {
        AssetMeta {
            format: SourceFormat::Png,
            width: 4000,
            height: 3000,
            has_alpha: true,
            animated: false,
            frames: 1,
            layout: PixelLayout {
                channels: 4,
                bit_depth: 16,
                coding: Coding::Plain,
            },
            byte_len: 5 << 20,
            unreadable_header: None,
            issues: MetadataIssues::default(),
        }
    }

    #[test]
    fn every_field_survives_the_round_trip() {
        assert_eq!(round_trip(&png()), png());
        let shape = McuShape {
            width: 2,
            height: 1,
            blocks: 4,
        };
        let issue = HeaderError {
            kind: HeaderErrorKind::Malformed,
            detail: "bad \"tag\"".to_owned(),
        };
        for coding in [
            Coding::JpegSequential(shape),
            Coding::JpegProgressive(shape),
            Coding::Gif { largest_frame: 7 },
            Coding::WebpAnimated,
        ] {
            let mut meta = png();
            meta.format = SourceFormat::Other;
            meta.animated = true;
            meta.frames = 12;
            meta.layout.coding = coding;
            meta.unreadable_header = Some(issue.clone());
            meta.issues.icc = Some(issue.clone());
            assert_eq!(round_trip(&meta), meta);
        }
    }

    #[test]
    fn every_format_survives_the_round_trip() {
        use SourceFormat::{Avif, Gif, Heic, Jpeg, Other, Png, Svg, Tiff, Webp};
        for format in [Jpeg, Png, Webp, Gif, Tiff, Svg, Avif, Heic, Other] {
            let meta = AssetMeta { format, ..png() };
            assert_eq!(round_trip(&meta).format, format);
        }
    }

    /// The stored v1 layout, byte for byte: rows written by any earlier
    /// build read back, and this build writes the same text.
    #[test]
    fn the_v1_layout_is_pinned() {
        let stored = r#"{"v":1,"format":"jpeg","width":4000,"height":3000,"hasAlpha":true,"animated":false,"frames":1,"channels":4,"bitDepth":16,"coding":{"kind":"jpegProgressive","mcu":[2,1,4]},"byteLen":5242880,"unreadableHeader":null,"orientationIssue":{"kind":"truncated","detail":"exif"},"iccIssue":null}"#;
        let mut meta = png();
        meta.format = SourceFormat::Jpeg;
        meta.layout.coding = Coding::JpegProgressive(McuShape {
            width: 2,
            height: 1,
            blocks: 4,
        });
        meta.issues.orientation = Some(HeaderError {
            kind: HeaderErrorKind::Truncated,
            detail: "exif".to_owned(),
        });
        assert_eq!(encode(&meta).unwrap().get(), stored);
        let raw = RawValue::from_string(stored.to_owned()).unwrap();
        assert_eq!(decode(&raw).unwrap(), meta);
    }

    /// Strict: a field this layout never writes is refused, not skipped.
    #[test]
    fn an_unknown_field_is_refused() {
        let mut meta = png();
        meta.issues.icc = Some(HeaderError {
            kind: HeaderErrorKind::Unsupported,
            detail: "icc".to_owned(),
        });
        let stored = encode(&meta).unwrap();
        for (from, to) in [
            ("\"v\":1", "\"v\":1,\"extra\":0"),
            ("\"kind\":\"plain\"", "\"kind\":\"plain\",\"extra\":0"),
            ("\"detail\":\"icc\"", "\"detail\":\"icc\",\"extra\":0"),
        ] {
            assert!(stored.get().contains(from), "{from}");
            let extra = RawValue::from_string(stored.get().replace(from, to)).unwrap();
            assert!(matches!(decode(&extra), Err(ProbeError::Json(_))), "{to}");
        }
    }

    #[test]
    fn another_version_or_a_bad_field_is_refused() {
        let stored = encode(&png()).unwrap();
        let other = RawValue::from_string(stored.get().replace("\"v\":1", "\"v\":2")).unwrap();
        assert!(matches!(decode(&other), Err(ProbeError::Version(Some(2)))));
        let bad = RawValue::from_string(stored.get().replace("\"png\"", "\"bmp\"")).unwrap();
        assert!(matches!(decode(&bad), Err(ProbeError::Json(_))));
    }
}

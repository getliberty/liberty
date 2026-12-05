//! Source and output image formats: the one home of MIME types and `fm=` names.

const JPEG: &str = "image/jpeg";
const PNG: &str = "image/png";
const WEBP: &str = "image/webp";
const GIF: &str = "image/gif";
const AVIF: &str = "image/avif";
/// Bytes of no known type (RFC 2046 §4.5.1).
const OCTET_STREAM: &str = "application/octet-stream";

/// The format of a stored image asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceFormat {
    /// JPEG (baseline or progressive).
    Jpeg,
    /// PNG (APNG: first frame only).
    Png,
    /// WebP (animated: first frame only).
    Webp,
    /// GIF (animated: first frame only).
    Gif,
    /// TIFF.
    Tiff,
    /// SVG: never rasterised; always served as stored.
    Svg,
    /// AVIF: not decodable yet (needs dav1d); served as stored.
    Avif,
    /// HEIC (HEIF with HEVC-coded images, as iPhones write): not
    /// decodable; served as stored.
    Heic,
    /// Anything else (PSD, MP4, …): served as stored.
    Other,
}

impl SourceFormat {
    /// The MIME type of the source.
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Jpeg => JPEG,
            Self::Png => PNG,
            Self::Webp => WEBP,
            Self::Gif => GIF,
            Self::Tiff => "image/tiff",
            Self::Svg => "image/svg+xml",
            Self::Avif => AVIF,
            // Pending fixture `upload-heic`.
            Self::Heic => "image/heic",
            Self::Other => OCTET_STREAM,
        }
    }

    /// The asset extension of the format, as Sanity names it (`jpg`, not
    /// `jpeg`). `None` for [`Self::Other`], which has no single name.
    pub fn extension(self) -> Option<&'static str> {
        match self {
            Self::Jpeg => Some("jpg"),
            Self::Png => Some("png"),
            Self::Webp => Some("webp"),
            Self::Gif => Some("gif"),
            Self::Tiff => Some("tiff"),
            Self::Svg => Some("svg"),
            Self::Avif => Some("avif"),
            // Pending fixture `upload-heic`.
            Self::Heic => Some("heic"),
            Self::Other => None,
        }
    }

    /// Whether Liberty can decode this format to pixels.
    pub fn is_decodable(self) -> bool {
        matches!(
            self,
            Self::Jpeg | Self::Png | Self::Webp | Self::Gif | Self::Tiff
        )
    }
}

/// An encodable output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputFormat {
    /// JPEG; `progressive` for `fm=pjpg`.
    Jpeg {
        /// Progressive scan order.
        progressive: bool,
    },
    /// PNG (lossless).
    Png,
    /// Lossy WebP.
    Webp,
    /// AVIF.
    Avif,
    /// GIF (single frame).
    Gif,
    /// JSON metadata (`fm=json`).
    Json,
}

/// The `fm=` values and the output each names.
const PARAMS: [(&str, OutputFormat); 6] = [
    ("jpg", OutputFormat::Jpeg { progressive: false }),
    ("pjpg", OutputFormat::Jpeg { progressive: true }),
    ("png", OutputFormat::Png),
    // AVIF is a Liberty extension: Sanity only serves it through `auto=format`.
    ("webp", OutputFormat::Webp),
    ("avif", OutputFormat::Avif),
    ("json", OutputFormat::Json),
];

/// What `fm` accepts, for error messages; a test keeps it in step with [`PARAMS`].
pub(crate) const PARAM_EXPECTED: &str = "one of jpg, pjpg, png, webp, avif, json";

impl OutputFormat {
    /// The format an `fm=` value names.
    pub(crate) fn from_param(value: &str) -> Option<Self> {
        PARAMS
            .iter()
            .find_map(|&(name, format)| (name == value).then_some(format))
    }

    /// The `Content-Type` of the encoded output.
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Jpeg { .. } => JPEG,
            Self::Png => PNG,
            Self::Webp => WEBP,
            Self::Avif => AVIF,
            Self::Gif => GIF,
            Self::Json => "application/json",
        }
    }

    /// Whether Liberty's writer for the format embeds an ICC profile
    /// (`cs=origin` falls back to sRGB pixels for the others).
    pub fn carries_icc(self) -> bool {
        matches!(self, Self::Jpeg { .. } | Self::Png)
    }

    /// Whether the format can carry an alpha channel.
    pub fn supports_alpha(self) -> bool {
        matches!(self, Self::Png | Self::Webp | Self::Avif | Self::Gif)
    }

    /// The format used when no `fm`/`auto=format` applies: the source's own
    /// (TIFF is not web-safe and becomes PNG with alpha, JPEG without).
    pub fn natural(source: SourceFormat, has_alpha: bool) -> Self {
        match source {
            SourceFormat::Png | SourceFormat::Svg | SourceFormat::Heic | SourceFormat::Other => {
                Self::Png
            }
            SourceFormat::Tiff if has_alpha => Self::Png,
            SourceFormat::Webp => Self::Webp,
            SourceFormat::Gif => Self::Gif,
            SourceFormat::Avif => Self::Avif,
            SourceFormat::Jpeg | SourceFormat::Tiff => Self::Jpeg { progressive: false },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn param_expectation_lists_every_name() {
        let names: Vec<&str> = PARAMS.iter().map(|&(name, _)| name).collect();
        assert_eq!(PARAM_EXPECTED, format!("one of {}", names.join(", ")));
    }

    #[test]
    fn params_round_trip() {
        for (name, format) in PARAMS {
            assert_eq!(OutputFormat::from_param(name), Some(format));
        }
        assert_eq!(OutputFormat::from_param("gif"), None);
    }

    #[test]
    fn extensions_are_sanitys_names() {
        use SourceFormat::{Avif, Gif, Heic, Jpeg, Other, Png, Svg, Tiff, Webp};
        let table = [
            (Jpeg, Some("jpg")),
            (Png, Some("png")),
            (Webp, Some("webp")),
            (Gif, Some("gif")),
            (Tiff, Some("tiff")),
            (Svg, Some("svg")),
            (Avif, Some("avif")),
            (Heic, Some("heic")),
            (Other, None),
        ];
        for (format, extension) in table {
            assert_eq!(format.extension(), extension, "{format:?}");
        }
    }
}

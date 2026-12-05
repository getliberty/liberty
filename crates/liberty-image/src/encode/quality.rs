//! Encoder quality defaults.

use super::OutputFormat;

/// Default quality for JPEG and WebP (Sanity documents 75).
const DEFAULT_LOSSY: u8 = 75;
/// Default AVIF quality: AVIF at ~60 is visually close to JPEG at 75.
const DEFAULT_AVIF: u8 = 60;

/// The encoder quality (1–100) for `format`, given `q`; `None` for lossless formats.
///
/// `q=0` is accepted by the parser but encoders need at least 1.
pub fn quality(format: OutputFormat, requested: Option<u8>) -> Option<u8> {
    let default = match format {
        OutputFormat::Jpeg { .. } | OutputFormat::Webp => DEFAULT_LOSSY,
        OutputFormat::Avif => DEFAULT_AVIF,
        OutputFormat::Png | OutputFormat::Gif | OutputFormat::Json => return None,
    };
    Some(requested.unwrap_or(default).clamp(1, 100))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let jpeg = OutputFormat::Jpeg { progressive: false };
        assert_eq!(quality(jpeg, None), Some(75));
        assert_eq!(quality(OutputFormat::Webp, Some(90)), Some(90));
        assert_eq!(quality(OutputFormat::Avif, None), Some(60));
        assert_eq!(quality(jpeg, Some(0)), Some(1));
        assert_eq!(quality(OutputFormat::Png, Some(50)), None);
    }
}

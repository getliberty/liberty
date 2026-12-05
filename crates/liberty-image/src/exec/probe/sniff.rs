//! [`sniff`]: the source format from the first bytes (for HEIF, its
//! `ftyp` brands or primary item), never from pixels.

use liberty_core::Limits;

use super::heif;
use crate::encode::SourceFormat;
use crate::exec::ExecError;

/// How far into a text file to look for an `<svg` root element.
const SVG_WINDOW: usize = 4096;

/// What sniffing found.
pub(super) enum Sniffed {
    /// An AVIF or HEIC image, with the header facts its walk read.
    Heif(heif::HeifFacts),
    /// A format named by its magic number or root element, or
    /// [`SourceFormat::Other`] for a container without an AVIF or HEIC image.
    Format(SourceFormat),
    /// No known image.
    Unknown,
}

/// Sniffs the format of `bytes` from its magic number (or, for SVG, its
/// root element; for an ISOBMFF file, its `ftyp` brands). Returns `None`
/// for bytes that are no known image, [`SourceFormat::Other`] for a
/// container that holds no AVIF or HEIC image (MP4, …).
///
/// A HEIF file is walked to its `meta` box (a bare `mif1` is named by its
/// primary item's coding): an unreadable one is [`ExecError::Decode`], one
/// over a header cap [`ExecError::DecoderLimit`]. O(magic) time; for a HEIF
/// file O(top-level boxes + `meta` bytes).
pub fn sniff(bytes: &[u8]) -> Result<Option<SourceFormat>, ExecError> {
    Ok(match sniffed(bytes)? {
        Sniffed::Heif(facts) => Some(facts.format),
        Sniffed::Format(format) => Some(format),
        Sniffed::Unknown => None,
    })
}

/// [`sniff`], keeping the facts of a HEIF walk so the probe walks once.
pub(super) fn sniffed(bytes: &[u8]) -> Result<Sniffed, ExecError> {
    if bytes.get(4..8) == Some(b"ftyp") {
        return Ok(match heif::probe(bytes, &Limits::DEFAULT.image)? {
            Some(facts) => Sniffed::Heif(facts),
            None => Sniffed::Format(SourceFormat::Other),
        });
    }
    Ok(magic(bytes).map_or(Sniffed::Unknown, Sniffed::Format))
}

/// The format named by a magic number or an SVG root element.
fn magic(bytes: &[u8]) -> Option<SourceFormat> {
    let starts = |magic: &[u8]| bytes.starts_with(magic);
    if starts(b"\xFF\xD8\xFF") {
        Some(SourceFormat::Jpeg)
    } else if starts(b"\x89PNG\r\n\x1a\n") {
        Some(SourceFormat::Png)
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        Some(SourceFormat::Gif)
    } else if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(SourceFormat::Webp)
    } else if starts(b"II*\0") || starts(b"MM\0*") {
        Some(SourceFormat::Tiff)
    } else if is_svg(bytes) {
        Some(SourceFormat::Svg)
    } else {
        None
    }
}

/// An XML or SVG document whose first element is `<svg`.
fn is_svg(bytes: &[u8]) -> bool {
    let window = bytes.get(..SVG_WINDOW).unwrap_or(bytes);
    let text = window.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(window);
    let Some(first) = text.iter().position(|b| !b.is_ascii_whitespace()) else {
        return false;
    };
    let text = text.get(first..).unwrap_or_default();
    if !text.starts_with(b"<") {
        return false;
    }
    // Skip the prolog (`<?xml …?>`, comments, `<!DOCTYPE …>`) to the first element.
    let mut rest = text;
    while let Some(at) = rest.iter().position(|&b| b == b'<') {
        rest = rest.get(at..).unwrap_or_default();
        match rest.get(1) {
            Some(b'?' | b'!') => {
                let end = rest.iter().position(|&b| b == b'>').unwrap_or(rest.len());
                rest = rest.get(end..).unwrap_or_default();
            }
            _ => return rest.get(1..4) == Some(b"svg"),
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format_of(bytes: &[u8]) -> Option<SourceFormat> {
        sniff(bytes).unwrap()
    }

    #[test]
    fn detects_svg_documents() {
        for svg in [
            &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
            b"\xEF\xBB\xBF  <?xml version='1.0'?>\n<!-- c --><!DOCTYPE svg><svg/>",
        ] {
            assert_eq!(format_of(svg), Some(SourceFormat::Svg));
        }
        assert_eq!(format_of(b"<html><svg/></html>"), None);
        assert_eq!(format_of(b"plain text"), None);
    }

    #[test]
    fn detects_containers() {
        let mp4 = b"\0\0\0\x10ftypisom\0\0\0\0";
        assert_eq!(format_of(mp4), Some(SourceFormat::Other));
        // AVIF by its brand, but no `meta` box to size it: unreadable.
        let avif_without_meta = b"\0\0\0\x10ftypavif\0\0\0\0";
        assert!(matches!(
            sniff(avif_without_meta),
            Err(ExecError::Decode(_))
        ));
        assert_eq!(format_of(b"RIFF\0\0\0\0WEBPVP8 "), Some(SourceFormat::Webp));
    }
}

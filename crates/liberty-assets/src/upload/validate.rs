//! Upload validation: the sniffed image type and size ([`image_shape`]),
//! a file's type and extension ([`file_type`]), `meta` values ([`wants`]).

use liberty_core::{AssetKind, Extension};
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{AssetMeta, ExecError};
use liberty_image::metadata::{Dimensions, MetadataWants};
use liberty_wire::MetaSelection;

use crate::error::{AssetError, UnsupportedKind};

/// What the bytes of an image upload are, from their headers.
#[derive(Debug)]
pub(super) struct ImageShape {
    /// The header facts (stored with the blob for serving).
    pub(super) probe: AssetMeta,
    /// `image { width, height }` of the asset id.
    pub(super) kind: AssetKind,
    /// Width and height (after EXIF orientation).
    pub(super) dimensions: Dimensions,
    /// From the sniffed format (`jpg`), never from the client.
    pub(super) extension: Extension,
}

/// Sniffs and sizes an image upload, decoding no pixels (AVIF and HEIC by
/// their HEIF `meta` box, SVG by its root). Bytes that are no image
/// format are [`UnsupportedKind::ImageType`] (400), as are containers
/// without an AVIF or HEIC image (MP4); a known format whose header or SVG
/// root cannot be read is [`AssetError::InvalidImage`] (422).
/// O(header bytes; for SVG at most its first 64 KiB).
pub(super) fn image_shape(bytes: &[u8]) -> Result<ImageShape, AssetError> {
    let unsupported = || AssetError::Unsupported(UnsupportedKind::ImageType);
    let mut probe = AssetMeta::probe(bytes).map_err(|error| match error {
        ExecError::UnsupportedFormat => unsupported(),
        other => AssetError::InvalidImage(other),
    })?;
    if let Some(header) = &probe.unreadable_header {
        return Err(AssetError::InvalidImage(ExecError::Decode(Box::new(
            header.clone(),
        ))));
    }
    if probe.format == SourceFormat::Other {
        return Err(unsupported());
    }
    // The header probe cannot size an SVG: its root does, and the stored
    // probe (`fm=json`) carries that size.
    probe.size_svg(bytes).map_err(AssetError::svg_size)?;
    let (width, height) = (probe.width, probe.height);
    if width == 0 || height == 0 {
        return Err(AssetError::InvalidImage(ExecError::Decode(
            "the image has no pixels".into(),
        )));
    }
    let extension = probe
        .format
        .extension()
        .and_then(|name| Extension::new(name).ok())
        .ok_or_else(unsupported)?;
    Ok(ImageShape {
        probe,
        kind: AssetKind::Image { width, height },
        dimensions: Dimensions::new(width, height),
        extension,
    })
}

/// A file's `mimeType` (the declared `Content-Type`, without parameters)
/// and extension: the `filename`'s, else the MIME subtype's (`pdf` from
/// `application/pdf`, `svg` from `image/svg+xml`), else `bin`.
pub(super) fn file_type(
    declared: Option<&mime::Mime>,
    filename: Option<&str>,
) -> (String, Extension) {
    let from_name = filename
        .and_then(|name| name.rsplit_once('.'))
        .and_then(|(_, extension)| Extension::new(&extension.to_ascii_lowercase()).ok());
    let from_type = || {
        declared.and_then(|mime| {
            let subtype = mime.subtype().as_str();
            let subtype = subtype.split_once('+').map_or(subtype, |(head, _)| head);
            Extension::new(&subtype.to_ascii_lowercase()).ok()
        })
    };
    let extension = from_name.or_else(from_type).unwrap_or_else(Extension::bin);
    let mime_type = declared
        .unwrap_or(&mime::APPLICATION_OCTET_STREAM)
        .essence_str();
    (mime_type.to_owned(), extension)
}

/// Canonical MIME type for a validated lowercase file [`Extension`] when an
/// import provenance upload carries no `declared_type` (`@sanity/export`
/// strips `mimeType` from `assets.json`), falling back to
/// `application/octet-stream`. `O(1)`.
pub(super) fn mime_for_extension(extension: &Extension) -> &'static str {
    match extension.as_str() {
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "application/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "7z" => "application/x-7z-compressed",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "rtf" => "application/rtf",
        "epub" => "application/epub+zip",
        _ => "application/octet-stream",
    }
}

/// The metadata fields `meta` asks for.
pub(super) fn wants(meta: &MetaSelection) -> MetadataWants {
    match meta {
        MetaSelection::Default => MetadataWants::default(),
        MetaSelection::Listed(fields) => fields
            .iter()
            .fold(MetadataWants::NONE, |wants, field| wants.with(*field)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_extension_from_name_then_type_then_bin() {
        let pdf: mime::Mime = "application/pdf".parse().unwrap();
        let svg: mime::Mime = "image/svg+xml".parse().unwrap();
        let ext = |declared: Option<&mime::Mime>, name| file_type(declared, name).1;
        assert_eq!(ext(Some(&pdf), Some("Report.DOCX")).as_str(), "docx");
        assert_eq!(ext(Some(&pdf), Some("no-extension")).as_str(), "pdf");
        assert_eq!(ext(Some(&svg), None).as_str(), "svg");
        assert_eq!(ext(None, Some("weird.ex-t")).as_str(), "bin");
        assert_eq!(file_type(None, None).0, "application/octet-stream");
    }
}

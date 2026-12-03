//! The pieces of the id syntax ([`Extension`], [`AssetHash`],
//! [`AssetKind`], dimensions) and its one writer per form: [`IdText`]
//! for ids, [`FileName`] for CDN file names.

use std::fmt;
use std::str::FromStr;

use super::{AssetIdError, Sha1Hex};

/// The longest extension: keeps every `AssetId` a valid `DocumentId`
/// (`file-` + 40 + `-` + 32, or with dimensions, stays under 128).
pub(super) const MAX_EXTENSION_LEN: usize = 32;
/// The longest lenient hash: a SHA-256 in hex.
pub(super) const MAX_HASH_LEN: usize = 64;

/// The file extension of an asset id: 1 to 32 of `a-z 0-9` (`jpg`, `pdf`, …).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Extension(String);

impl Extension {
    /// Validates `text` as an extension.
    pub fn new(text: &str) -> Result<Self, AssetIdError> {
        let valid = (1..=MAX_EXTENSION_LEN).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        valid
            .then(|| Self(text.to_owned()))
            .ok_or_else(|| AssetIdError::InvalidExtension(text.to_owned()))
    }

    /// `bin`: the extension of a file whose name and type give none.
    pub fn bin() -> Self {
        Self("bin".to_owned())
    }

    /// The extension as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Extension {
    type Err = AssetIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::new(text)
    }
}

impl fmt::Display for Extension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The hash of a [`CdnAssetId`]: 1 to 64 of `A-Z a-z 0-9 _`. A [`Sha1Hex`]
/// for every asset Liberty stores; other hashes parse but name no asset.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AssetHash(String);

impl AssetHash {
    /// Validates `text` as a hash.
    pub fn new(text: &str) -> Result<Self, AssetIdError> {
        let valid = (1..=MAX_HASH_LEN).contains(&text.len())
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        valid
            .then(|| Self(text.to_owned()))
            .ok_or_else(|| AssetIdError::InvalidHash(text.to_owned()))
    }

    /// The hash as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<Sha1Hex> for AssetHash {
    fn from(sha1: Sha1Hex) -> Self {
        Self(sha1.to_string())
    }
}

impl fmt::Display for AssetHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The asset family (`image` or `file`): selects the file name syntax, id
/// prefix and CDN path segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetFamily {
    /// Image assets (`images/<hash>-<w>x<h>.<ext>`, id prefix `image`).
    Image,
    /// File assets (`files/<hash>.<ext>`, id prefix `file`).
    File,
}

impl AssetFamily {
    /// The id prefix: `image` or `file`.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::File => "file",
        }
    }

    /// The first CDN path segment and archive directory: `images` or `files`.
    pub const fn cdn_segment(self) -> &'static str {
        match self {
            Self::Image => "images",
            Self::File => "files",
        }
    }
}

/// What an asset id names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetKind {
    /// `image-<sha1>-<width>x<height>-<ext>`.
    Image {
        /// Width in pixels, at least 1.
        width: u32,
        /// Height in pixels, at least 1.
        height: u32,
    },
    /// `file-<sha1>-<ext>`.
    File,
}

impl AssetKind {
    /// Whether this id names an image or a file.
    pub const fn family(self) -> AssetFamily {
        match self {
            Self::Image { .. } => AssetFamily::Image,
            Self::File => AssetFamily::File,
        }
    }

    /// The id prefix: `image` or `file`.
    pub(super) const fn prefix(self) -> &'static str {
        self.family().prefix()
    }

    /// The first CDN path segment: `images` or `files`.
    pub(super) const fn cdn_segment(self) -> &'static str {
        self.family().cdn_segment()
    }
}

/// `<w>x<h>`: decimal, at least 1, no sign or leading zero (one spelling per size).
pub(super) fn image_kind(dimensions: &str) -> Option<AssetKind> {
    let (width, height) = dimensions.split_once('x')?;
    Some(AssetKind::Image {
        width: dimension(width)?,
        height: dimension(height)?,
    })
}

fn dimension(digits: &str) -> Option<u32> {
    let canonical = digits.bytes().all(|b| b.is_ascii_digit()) && !digits.starts_with('0');
    canonical.then(|| digits.parse().ok()).flatten()
}

/// The one writer of the id syntax.
pub(super) struct IdText<'a>(
    pub(super) AssetKind,
    pub(super) &'a dyn fmt::Display,
    pub(super) &'a Extension,
);

impl fmt::Display for IdText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(kind, hash, extension) = self;
        let prefix = kind.prefix();
        match kind {
            AssetKind::Image { width, height } => {
                write!(f, "{prefix}-{hash}-{width}x{height}-{extension}")
            }
            AssetKind::File => write!(f, "{prefix}-{hash}-{extension}"),
        }
    }
}

/// The one writer of the CDN file name syntax.
pub(super) struct FileName<'a>(
    pub(super) AssetKind,
    pub(super) &'a dyn fmt::Display,
    pub(super) &'a Extension,
);

impl fmt::Display for FileName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(kind, hash, extension) = self;
        match kind {
            AssetKind::Image { width, height } => {
                write!(f, "{hash}-{width}x{height}.{extension}")
            }
            AssetKind::File => write!(f, "{hash}.{extension}"),
        }
    }
}

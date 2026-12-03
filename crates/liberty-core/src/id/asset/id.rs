//! [`AssetId`] (strict: a stored asset's id) and [`CdnAssetId`] (lenient:
//! what a reference or URL may spell), and the one parser of the id syntax.

use std::fmt;
use std::str::FromStr;

use super::digest::decode_hex;
use super::text::{FileName, IdText, image_kind};
use super::{AssetFamily, AssetHash, AssetIdError, AssetKind, Extension, Sha1Hex};
use crate::{DatasetName, DocumentId, ProjectId};

/// The id of an asset document Liberty stores (`image-…` or `file-…`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AssetId {
    /// Image (with its dimensions) or file.
    pub kind: AssetKind,
    /// The SHA-1 of the asset's bytes.
    pub sha1: Sha1Hex,
    /// The file extension.
    pub extension: Extension,
}

impl AssetId {
    /// The asset document's `_id`. Every `AssetId` spells a valid one: the
    /// hash is hex, the extension `[a-z0-9]{1,32}`, the dimensions digits,
    /// so the text stays within the document id rules and 128 characters.
    pub fn document_id(&self) -> DocumentId {
        DocumentId::from_valid_base(self.to_string())
    }

    /// The CDN path of the asset in `project`/`dataset`, without a vanity
    /// name: what [`CdnPath::parse`] reads back to this id.
    pub fn cdn_path(&self, project: &ProjectId, dataset: &DatasetName) -> String {
        let file = FileName(self.kind, &self.sha1, &self.extension);
        let segment = self.kind.cdn_segment();
        format!("/{segment}/{project}/{dataset}/{file}")
    }

    /// The CDN file name: `<sha1>-<w>x<h>.<ext>` or `<sha1>.<ext>`.
    pub fn file_name(&self) -> String {
        FileName(self.kind, &self.sha1, &self.extension).to_string()
    }

    /// Parses a CDN file name of `family` (`<sha1>-<w>x<h>.<ext>` for
    /// images, `<sha1>.<ext>` for files): the exact inverse of
    /// [`AssetId::file_name`].
    pub fn from_file_name(family: AssetFamily, name: &str) -> Result<Self, AssetIdError> {
        let cdn = CdnAssetId::from_file_name(family, name)
            .ok_or_else(|| AssetIdError::Malformed(name.to_owned()))?;
        Self::try_from(cdn)
    }
}

impl FromStr for AssetId {
    type Err = AssetIdError;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        Self::try_from(id.parse::<CdnAssetId>()?)
    }
}

impl TryFrom<CdnAssetId> for AssetId {
    type Error = AssetIdError;

    /// Narrows a CDN id to a stored asset's id: its hash must be a SHA-1.
    fn try_from(id: CdnAssetId) -> Result<Self, Self::Error> {
        let Some(bytes) = decode_hex(id.hash.as_str()) else {
            return Err(AssetIdError::NotSha1(id.to_string()));
        };
        Ok(Self {
            kind: id.kind,
            sha1: Sha1Hex::from_bytes(bytes),
            extension: id.extension,
        })
    }
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        IdText(self.kind, &self.sha1, &self.extension).fmt(f)
    }
}

/// An asset id as an `asset._ref` or a CDN URL may spell it: any
/// [`AssetHash`]. Parsing [`AssetId`] goes through this type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CdnAssetId {
    /// Image (with its dimensions) or file.
    pub kind: AssetKind,
    /// The content hash.
    pub hash: AssetHash,
    /// The file extension.
    pub extension: Extension,
}

impl CdnAssetId {
    /// The CDN file name: `<hash>-<w>x<h>.<ext>` or `<hash>.<ext>`.
    pub fn file_name(&self) -> String {
        FileName(self.kind, &self.hash, &self.extension).to_string()
    }

    /// Parses a CDN file name of `family` (an image's carries its
    /// dimensions); `None` when it is not one.
    pub(super) fn from_file_name(family: AssetFamily, name: &str) -> Option<Self> {
        let (stem, extension) = name.rsplit_once('.')?;
        let (hash, kind) = match family {
            AssetFamily::Image => {
                let (hash, dimensions) = stem.split_once('-')?;
                (hash, image_kind(dimensions)?)
            }
            AssetFamily::File => (stem, AssetKind::File),
        };
        Self::from_parts(kind, hash, extension)
    }

    fn from_parts(kind: AssetKind, hash: &str, extension: &str) -> Option<Self> {
        Some(Self {
            kind,
            hash: AssetHash::new(hash).ok()?,
            extension: Extension::new(extension).ok()?,
        })
    }
}

impl From<AssetId> for CdnAssetId {
    fn from(id: AssetId) -> Self {
        Self {
            kind: id.kind,
            hash: id.sha1.into(),
            extension: id.extension,
        }
    }
}

impl FromStr for CdnAssetId {
    type Err = AssetIdError;

    /// The one parser of the id syntax: `image-<hash>-<w>x<h>-<ext>` or
    /// `file-<hash>-<ext>`.
    fn from_str(id: &str) -> Result<Self, Self::Err> {
        let mut segments = id.split('-');
        let parsed = match (
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
        ) {
            (Some("image"), Some(hash), Some(dimensions), Some(extension), None) => {
                image_kind(dimensions).and_then(|kind| Self::from_parts(kind, hash, extension))
            }
            (Some("file"), Some(hash), Some(extension), None, None) => {
                Self::from_parts(AssetKind::File, hash, extension)
            }
            _ => None,
        };
        parsed.ok_or_else(|| AssetIdError::Malformed(id.to_owned()))
    }
}

impl fmt::Display for CdnAssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        IdText(self.kind, &self.hash, &self.extension).fmt(f)
    }
}

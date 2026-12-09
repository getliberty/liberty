//! Import provenance for [`super::UploadService`]: verifying the computed
//! [`AssetId`] against an export archive's expected id and carrying the
//! restorable fields from `assets.json` (plan M6-A1, Q4, Q5, Q10).
//!
//! HTTP uploads never carry provenance (`UploadRequest::provenance` is always
//! `None`).

use liberty_core::{AssetFamily, AssetId};
use liberty_store::{AssetFieldKey, DatasetHandle};
use liberty_value::{Object, ObjectBuilder, Value};

use super::{BodyStream, PreparedUpload, UploadKind, UploadRequest, UploadService};
use crate::blob::BlobStore;
use crate::catalog::{AssetCatalog, AssetDocuments, DocumentsError};
use crate::error::AssetError;

/// Server-authoritative fields of an asset document that import provenance may
/// never set or override: derived exclusively from the uploaded bytes, the
/// target dataset location, or the commit transaction.
///
/// Matches `@sanity/export`'s stripped set (`_id`, `_type`, `assetId`,
/// `extension`, `mimeType`, `path`, `uploadId`, `url`; `EXP/AssetHandler.ts`)
/// unioned with `@sanity/import`'s non-restorable identity and blob fields
/// (`_rev`, `sha1hash`, `size`; `IMP/uploadAssets.ts`), plus `_system` so an
/// untrusted `assets.json` cannot inject system flags (e.g. `_system.delete`).
pub const SERVER_OWNED_ASSET_FIELDS: &[&str] = &[
    "_id",
    "_type",
    "_rev",
    "_system",
    "assetId",
    "sha1hash",
    "extension",
    "mimeType",
    "size",
    "path",
    "url",
    "uploadId",
];

/// Whether `name` is a server-authoritative asset document field that
/// provenance may never set. `O(1)` (fixed 12-entry table).
pub(crate) fn is_server_owned_asset_field(name: &str) -> bool {
    SERVER_OWNED_ASSET_FIELDS.contains(&name)
}

/// How a provenance upload checks the [`AssetId`] computed from the uploaded
/// bytes against the id named by the export archive (plan Q5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedAssetId {
    /// Require the computed id to equal this exact id; refuse with
    /// [`AssetError::IdMismatch`] before storing bytes or writing a document.
    Exact(AssetId),
    /// Accept bytes that hash to another id than the archive names
    /// (`--rehash-mismatched-assets`), keeping this id's family and
    /// extension: only the SHA-1 (and an image's dimensions, read from its
    /// header) may differ; any other difference is refused with
    /// [`AssetError::IdMismatch`], so matching bytes keep exactly this id.
    Rehash(AssetId),
}

/// Restorable fields of an asset document from `assets.json` (including
/// `metadata`, `_createdAt`, `_updatedAt`, `originalFilename`, `label`,
/// `title`, `description`, `creditLine`, `source`, `altText`, and custom
/// fields).
///
/// Construction strips every key in [`SERVER_OWNED_ASSET_FIELDS`], so an
/// instance cannot represent a spoofed server-authoritative field.
#[derive(Debug, Clone, Default)]
pub struct ExportedAssetFields {
    restorable: Object,
}

impl PartialEq for ExportedAssetFields {
    fn eq(&self, other: &Self) -> bool {
        Value::Object(self.restorable.clone()).same_as(&Value::Object(other.restorable.clone()))
    }
}

impl Eq for ExportedAssetFields {}

impl ExportedAssetFields {
    /// An empty exported field set (for assets with no `assets.json` entry).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds restorable fields from a parsed `assets.json` object, stripping
    /// every key in [`SERVER_OWNED_ASSET_FIELDS`]. `O(fields)` time and space.
    pub fn from_object(raw: &Object) -> Self {
        let mut builder = ObjectBuilder::with_capacity(raw.len());
        for (key, value) in raw.iter() {
            if !is_server_owned_asset_field(key.as_str()) {
                builder.insert(key.clone(), value.clone());
            }
        }
        Self {
            restorable: builder.build(),
        }
    }

    /// The filtered restorable fields, in insertion order.
    pub const fn as_object(&self) -> &Object {
        &self.restorable
    }

    /// The filtered restorable fields, by value.
    pub fn into_object(self) -> Object {
        self.restorable
    }

    /// The exported `originalFilename`, if present and a string.
    pub fn original_filename(&self) -> Option<&str> {
        self.restorable
            .get("originalFilename")
            .and_then(Value::as_str)
    }

    /// The exported `_createdAt`, if present and a string.
    pub fn created_at(&self) -> Option<&str> {
        self.restorable.get("_createdAt").and_then(Value::as_str)
    }

    /// The exported `_updatedAt`, if present and a string.
    pub fn updated_at(&self) -> Option<&str> {
        self.restorable.get("_updatedAt").and_then(Value::as_str)
    }

    /// The exported `metadata` object (palette, lqip, blurHash, exif,
    /// location), if present and a JSON object. Non-object values are ignored
    /// so corrupt entries fall back to header facts on images.
    pub fn metadata(&self) -> Option<&Value> {
        self.restorable
            .get("metadata")
            .filter(|value| value.as_object().is_some())
    }
}

/// A normal upload already carries its fields. A staged import defers
/// the lookup until the wire digest is known, before claiming the blob.
pub(super) trait FieldSource {
    async fn resolve(
        self,
        key: AssetFieldKey,
        fields: &mut ExportedAssetFields,
    ) -> Result<(), DocumentsError>;
}

pub(super) struct Supplied;

impl FieldSource for Supplied {
    fn resolve(
        self,
        _key: AssetFieldKey,
        _fields: &mut ExportedAssetFields,
    ) -> impl Future<Output = Result<(), DocumentsError>> {
        std::future::ready(Ok(()))
    }
}

impl<F> FieldSource for F
where
    F: AsyncFnOnce(AssetFieldKey) -> Result<ExportedAssetFields, DocumentsError>,
{
    async fn resolve(
        self,
        key: AssetFieldKey,
        fields: &mut ExportedAssetFields,
    ) -> Result<(), DocumentsError> {
        *fields = self(key).await?;
        Ok(())
    }
}

impl<B: BlobStore, C: AssetCatalog, D: AssetDocuments> UploadService<B, C, D> {
    /// Prepare a staged import using the downloaded SHA-1 for the metadata
    /// lookup, including when a rehash changes the asset ID. The lookup runs
    /// once after ID validation. Finish with [`Self::commit`].
    pub async fn prepare_import(
        &self,
        ds: &DatasetHandle,
        expected: ExpectedAssetId,
        body: BodyStream,
        lookup: impl AsyncFnOnce(AssetFieldKey) -> Result<ExportedAssetFields, DocumentsError>,
    ) -> Result<PreparedUpload, AssetError> {
        let (ExpectedAssetId::Exact(id) | ExpectedAssetId::Rehash(id)) = &expected;
        let kind = match id.kind.family() {
            AssetFamily::Image => UploadKind::Image,
            AssetFamily::File => UploadKind::File,
        };
        let request = UploadRequest::for_import(
            kind,
            AssetProvenance {
                expected,
                fields: ExportedAssetFields::empty(),
            },
        );
        self.prepare_with(ds, request, body, lookup).await
    }
}

/// Import provenance attached to an [`super::UploadRequest`] by `liberty
/// import` (plan M6-A1).
///
/// With provenance present, [`super::UploadService`] verifies the computed id
/// according to [`Self::expected`], skips image metadata decoding (Q10), and
/// merges [`Self::fields`] through the single asset document builder while
/// keeping all [`SERVER_OWNED_ASSET_FIELDS`] server-authoritative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetProvenance {
    /// Expected asset id policy (`Exact` or `Rehash`).
    pub expected: ExpectedAssetId,
    /// Restorable fields from `assets.json`.
    pub fields: ExportedAssetFields,
}

impl AssetProvenance {
    /// Provenance that requires the uploaded bytes to compute `expected`.
    pub const fn exact(expected: AssetId, fields: ExportedAssetFields) -> Self {
        Self {
            expected: ExpectedAssetId::Exact(expected),
            fields,
        }
    }

    /// Provenance that accepts bytes hashing to another id than `expected`
    /// in its family and with its extension (`--rehash-mismatched-assets`,
    /// plan Q5).
    pub const fn rehash(expected: AssetId, fields: ExportedAssetFields) -> Self {
        Self {
            expected: ExpectedAssetId::Rehash(expected),
            fields,
        }
    }

    /// Checks `computed` against [`Self::expected`]. `O(1)`.
    pub(super) fn verify_id(&self, computed: &AssetId) -> Result<(), AssetError> {
        match &self.expected {
            ExpectedAssetId::Exact(expected) if expected != computed => {
                Err(AssetError::IdMismatch {
                    expected: expected.clone(),
                    computed: computed.clone(),
                })
            }
            ExpectedAssetId::Rehash(expected)
                if expected.kind.family() != computed.kind.family()
                    || expected.extension != computed.extension =>
            {
                Err(AssetError::IdMismatch {
                    expected: expected.clone(),
                    computed: computed.clone(),
                })
            }
            ExpectedAssetId::Exact(_) | ExpectedAssetId::Rehash(_) => Ok(()),
        }
    }
}

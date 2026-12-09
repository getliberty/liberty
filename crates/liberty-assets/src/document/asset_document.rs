//! [`AssetDocument`]: an asset document as the ports carry it, and its
//! builders ([`file_asset`], [`image_asset`]) over the fields every asset
//! document shares ([`AssetFields`]), in one key order.

use liberty_core::AssetId;
use liberty_value::{Object, Value};
use liberty_wire::{AssetSource, UploadParams};

use super::metadata_json::{ImageFacts, metadata_value};
use super::url::AssetLocation;
use crate::upload::{ExportedAssetFields, UploadKind, is_server_owned_asset_field};

/// Optional asset fields positioned explicitly in the canonical key order of
/// [`asset_document`]; extra restorable fields from provenance are appended
/// after them.
const STANDARD_OPTIONAL_FIELDS: &[&str] = &[
    "originalFilename",
    "label",
    "title",
    "description",
    "creditLine",
    "source",
    "metadata",
];

/// A `sanity.imageAsset` or `sanity.fileAsset` document, in insertion
/// order (the order clients see). Built by the document builders, read
/// back from the store.
/// Only this crate builds one, so every asset document has the wire shape.
#[derive(Debug, Clone)]
pub struct AssetDocument(Value);

impl AssetDocument {
    /// Wraps a document built by the builders or read back from the store.
    pub(crate) const fn from_value(value: Value) -> Self {
        Self(value)
    }

    /// The document.
    pub const fn as_value(&self) -> &Value {
        &self.0
    }

    /// The document, by value.
    pub fn into_value(self) -> Value {
        self.0
    }
}

/// What every asset document holds, image or file.
#[derive(Debug, Clone)]
pub(crate) struct AssetFields<'a> {
    /// `_id`; its SHA-1 is also `assetId` and `sha1hash`.
    pub(crate) id: &'a AssetId,
    /// `mimeType`.
    pub(crate) mime_type: &'a str,
    /// `size` in bytes.
    pub(crate) size: u64,
    /// `path` and `url`.
    pub(crate) location: AssetLocation,
    /// `originalFilename`, `label`, `title`, `description`, `creditLine`,
    /// `source`.
    pub(crate) params: &'a UploadParams,
    /// Restorable fields from `assets.json` on an import provenance upload;
    /// always `None` for HTTP uploads.
    pub(crate) exported: Option<&'a ExportedAssetFields>,
}

/// A `sanity.fileAsset` document.
pub(crate) fn file_asset(fields: &AssetFields<'_>) -> AssetDocument {
    let metadata = fields
        .exported
        .and_then(ExportedAssetFields::metadata)
        .cloned();
    asset_document(UploadKind::File.document_type(), fields, metadata)
}

/// A `sanity.imageAsset` document.
pub(crate) fn image_asset(fields: &AssetFields<'_>, facts: ImageFacts<'_>) -> AssetDocument {
    let metadata = fields
        .exported
        .and_then(ExportedAssetFields::metadata)
        .cloned()
        .unwrap_or_else(|| metadata_value(facts));
    asset_document(UploadKind::Image.document_type(), fields, Some(metadata))
}

/// The document of `type_name` with its keys in one fixed order (`_id,
/// _type, assetId, sha1hash, extension, mimeType, size, originalFilename,
/// path, url, label, title, description, creditLine, source, metadata`, then
/// any additional restorable provenance fields such as `altText`, `_createdAt`,
/// `_updatedAt` and custom fields); absent optional fields are left out.
/// Server-authoritative fields (`_id`, `_type`, `_rev`, `_system`, `assetId`,
/// `sha1hash`, `extension`, `mimeType`, `size`, `path`, `url`, `uploadId`) can
/// never be overridden by `fields.exported`. The order is our guess until the
/// fixture `upload-document-key-order`
/// records Sanity's.
fn asset_document(
    type_name: &str,
    fields: &AssetFields<'_>,
    metadata: Option<Value>,
) -> AssetDocument {
    let sha1 = fields.id.sha1.to_string();
    let params = fields.params;
    let exported = fields.exported;
    let mut out = Object::builder();
    out.insert("_id", fields.id.to_string().into());
    out.insert("_type", type_name.into());
    out.insert("assetId", sha1.as_str().into());
    out.insert("sha1hash", sha1.into());
    out.insert("extension", fields.id.extension.as_str().into());
    out.insert("mimeType", fields.mime_type.into());
    out.insert("size", byte_count(fields.size));
    insert_exported_or_text(
        &mut out,
        "originalFilename",
        exported,
        params.filename.as_deref(),
    );
    out.insert("path", fields.location.path.as_str().into());
    out.insert("url", fields.location.url.as_str().into());
    insert_exported_or_text(&mut out, "label", exported, params.label.as_deref());
    insert_exported_or_text(&mut out, "title", exported, params.title.as_deref());
    insert_exported_or_text(
        &mut out,
        "description",
        exported,
        params.description.as_deref(),
    );
    insert_exported_or_text(
        &mut out,
        "creditLine",
        exported,
        params.credit_line.as_deref(),
    );
    insert_source(&mut out, exported, params.source.as_ref());
    if let Some(metadata) = metadata {
        out.insert("metadata", metadata);
    }
    if let Some(exported) = exported {
        append_extra_exported(&mut out, exported);
    }
    AssetDocument::from_value(out.build().into())
}

fn insert_exported_or_text(
    out: &mut liberty_value::ObjectBuilder,
    key: &str,
    exported: Option<&ExportedAssetFields>,
    fallback: Option<&str>,
) {
    let text = exported
        .and_then(|fields| fields.as_object().get(key))
        .and_then(Value::as_str)
        .or(fallback);
    insert_text(out, key, text);
}

fn insert_source(
    out: &mut liberty_value::ObjectBuilder,
    exported: Option<&ExportedAssetFields>,
    fallback: Option<&AssetSource>,
) {
    if let Some(value) = exported
        .and_then(|fields| fields.as_object().get("source"))
        .filter(|value| value.as_object().is_some())
    {
        out.insert("source", value.clone());
    } else if let Some(source) = fallback {
        out.insert("source", source_value(source));
    }
}

/// Appends restorable exported fields not already placed in the canonical key
/// order (`altText`, `_createdAt`, `_updatedAt`, and custom fields), skipping
/// server-owned fields defensively. `O(exported.len())`.
fn append_extra_exported(out: &mut liberty_value::ObjectBuilder, exported: &ExportedAssetFields) {
    for (key, value) in exported.as_object().iter() {
        let name = key.as_str();
        if is_server_owned_asset_field(name) || STANDARD_OPTIONAL_FIELDS.contains(&name) {
            continue;
        }
        out.insert(key.clone(), value.clone());
    }
}

fn insert_text(out: &mut liberty_value::ObjectBuilder, key: &str, text: Option<&str>) {
    if let Some(text) = text {
        out.insert(key, text.into());
    }
}

fn source_value(source: &AssetSource) -> Value {
    let mut out = Object::builder();
    out.insert("id", source.id.as_str().into());
    insert_text(&mut out, "name", source.name.as_deref());
    insert_text(&mut out, "url", source.url.as_deref());
    out.build().into()
}

/// A byte count as a JSON number: exact, as uploads are far below 2^53
/// bytes (`max_file_upload_bytes`).
#[expect(
    clippy::cast_precision_loss,
    reason = "upload sizes are capped far below 2^53 bytes"
)]
fn byte_count(size: u64) -> Value {
    (size as f64).into()
}

//! One asset file of the archive through the single upload path
//! (`UploadService::prepare_import` and `commit`, plan M6-A1): its staged
//! `assets.json` fields, the id the export names (or, with
//! `--rehash-mismatched-assets`, the id of its bytes), and the typed outcome.

use futures_util::StreamExt as _;
use futures_util::stream;
use liberty_assets::{
    AssetCatalog, AssetDocuments, AssetError, BlobStore, BodyStream, Created, DocumentsError,
    ExpectedAssetId, ExportedAssetFields, UploadService, Uploader,
};
use liberty_core::{ApiVersion, AssetId, AssetIdError};
use liberty_store::{
    AssetFieldKey, Author, DatasetHandle, ImportJob, Store, StoreError, WriteGrants,
};
use liberty_value::Value;

use crate::archive::AssetBody;
use crate::options::IMPORT_AUTHOR;
use crate::options::MismatchedAssets;
use crate::report::AssetFailureReason;
use crate::report::archive_path;
use crate::{Error, Result};

/// What one upload did.
#[derive(Debug)]
pub(crate) enum Uploaded {
    /// A new asset document with this id.
    Created(AssetId),
    /// The dataset held these bytes already, under this id.
    Existing(AssetId),
    /// Not imported (a report entry).
    Failed(AssetFailureReason),
    /// Not uploaded: no document the job wrote points at it
    /// (`AssetSelection::Referenced`).
    NotReferenced,
}

/// Uploads asset `id` with `body` of its declared size into `ds`. Content refusals are
/// [`Uploaded::Failed`]; port failures (blob store, catalog, documents,
/// capacity) are errors that stop the import. `O(asset bytes)`.
pub(crate) async fn upload_one<B: BlobStore, C: AssetCatalog, D: AssetDocuments>(
    store: &Store,
    uploads: &UploadService<B, C, D>,
    ds: &DatasetHandle,
    job: &ImportJob,
    id: &AssetId,
    body: AssetBody,
    mismatched: MismatchedAssets,
) -> Result<Uploaded> {
    let expected = match mismatched {
        MismatchedAssets::Refuse => ExpectedAssetId::Exact(id.clone()),
        MismatchedAssets::Rehash => ExpectedAssetId::Rehash(id.clone()),
    };
    let upload = async {
        let prepared = uploads
            .prepare_import(ds, expected, body_stream(body), |key| {
                exported_fields(store, job, key)
            })
            .await?;
        uploads.commit(ds, prepared, &uploader()).await
    };
    match upload.await {
        Ok(outcome) => Ok(match outcome.document {
            Created::New(doc) => Uploaded::Created(document_id(doc.as_value())?),
            Created::Existing(doc) => Uploaded::Existing(document_id(doc.as_value())?),
        }),
        Err(error) => refused(id, error).map(Uploaded::Failed),
    }
}

/// The staged `assets.json` fields of `key`, or none when the map had no
/// entry for it. One primary-key probe.
async fn exported_fields(
    store: &Store,
    job: &ImportJob,
    key: AssetFieldKey,
) -> std::result::Result<ExportedAssetFields, DocumentsError> {
    let Some(body) = store.lookup_asset_fields(job, key).await? else {
        return Ok(ExportedAssetFields::empty());
    };
    let value: Value = body
        .as_json()
        .parse()
        .map_err(
            |error: liberty_value::Error| StoreError::InvalidStoredValue {
                column: "import_asset_fields.fields",
                value: key.to_string(),
                reason: error.to_string(),
            },
        )?;
    match value.as_object() {
        Some(object) => Ok(ExportedAssetFields::from_object(object)),
        None => Err(StoreError::InvalidStoredValue {
            column: "import_asset_fields.fields",
            value: key.to_string(),
            reason: "not a JSON object".to_owned(),
        }
        .into()),
    }
}

/// The archive reader enforces the declared size before handing off
/// chunks. A read failure stops the import through the upload port.
fn body_stream(body: AssetBody) -> BodyStream {
    stream::unfold(body, |mut body| async move {
        let chunk = body.next_chunk().await?.map_err(std::io::Error::other);
        Some((chunk, body))
    })
    .boxed()
}

/// Who an import's asset documents are created by: the import itself, with
/// every grant (the command runs with operator credentials, like `seed`).
fn uploader() -> Uploader {
    Uploader {
        author: Author::new(IMPORT_AUTHOR),
        write_grants: WriteGrants::allow_all(),
        api_version: ApiVersion::V1,
    }
}

/// The `_id` of a stored asset document.
fn document_id(doc: &Value) -> Result<AssetId> {
    let invalid = |value: &str, reason: String| StoreError::InvalidStoredValue {
        column: "documents.id",
        value: value.to_owned(),
        reason,
    };
    let Some(text) = doc.get("_id").and_then(Value::as_str) else {
        return Err(invalid("", "an asset document has no string `_id`".to_owned()).into());
    };
    text.parse()
        .map_err(|error: AssetIdError| invalid(text, error.to_string()).into())
}

/// The report entry for a refused upload of `id`, or the error when the
/// refusal is not about the asset's content.
fn refused(id: &AssetId, error: AssetError) -> Result<AssetFailureReason> {
    match error {
        AssetError::Busy => Err(Error::UploadBusy {
            asset: archive_path(id),
        }),
        AssetError::IdMismatch { computed, .. } => Ok(AssetFailureReason::IdMismatch { computed }),
        AssetError::TooLarge { limit } => Ok(AssetFailureReason::TooLarge { limit }),
        content @ (AssetError::Unsupported(_)
        | AssetError::InvalidImage(_)
        | AssetError::HashCollision) => Ok(AssetFailureReason::Unreadable {
            message: content.to_string(),
        }),
        other => Err(Error::Asset {
            asset: archive_path(id),
            source: Box::new(other),
        }),
    }
}

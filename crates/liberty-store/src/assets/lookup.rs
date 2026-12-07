//! Reading the catalog, always through the reading project's own claim: a
//! blob by SHA-1, and an asset in one dataset (serving): the asset document
//! exists there + its blob facts + the document fields a response needs, in
//! one statement.
//!
//! Serving, GC and purge use the indexed `asset_documents` projection
//! (see `schema/current.sql`). GC counts even tombstoned references until
//! purge drains them. Purge checks live siblings before releasing a claim.

use liberty_core::{AssetId, DatasetScope, ProjectId, Sha1Hex};
use serde_json::value::RawValue;
use sqlx::types::Json;

use super::blobs::{AssetBlobs, BlobColumns, StoredBlob};
use super::dataset_settings::AssetAccess;
use crate::catalog::{DatasetHandle, decode};
use crate::error::StoreError;

/// An asset as one dataset sees it ([`AssetBlobs::in_dataset`]).
#[derive(Debug, Clone)]
pub struct AssetLookup {
    /// The dataset, with its current ACL mode.
    pub dataset: DatasetHandle,
    /// Its current asset access mode.
    pub asset_access: AssetAccess,
    /// The asset's state in it.
    pub presence: AssetPresence,
}

/// Whether a dataset has an asset ([`AssetLookup::presence`]).
#[derive(Debug, Clone)]
pub enum AssetPresence {
    /// The dataset has no asset document with that id: not found, whether
    /// or not another dataset stored the bytes.
    NoDocument,
    /// The document exists but its project has no stored blob with that
    /// SHA-1 (written without uploading the bytes, a put that has not
    /// finished, or collected): not found, distinguishable for logs.
    NoBlob,
    /// The document and its blob.
    Stored {
        /// The blob.
        blob: StoredBlob,
        /// What a response needs of the document.
        document: AssetDocumentFacts,
    },
}

/// The fields of an asset document a CDN response needs
/// ([`AssetPresence::Stored`]); `None` where the document lacks one or it
/// is not a string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetDocumentFacts {
    /// `originalFilename`: the download name of `dl` without a name.
    pub original_filename: Option<String>,
    /// `mimeType`: a file's `Content-Type`.
    pub mime_type: Option<String>,
}

impl AssetBlobs<'_> {
    /// The stored blob whose SHA-1 is `sha1`, if `project` claims it (a
    /// blob only another project claims is `None`). A read for responses
    /// and diagnostics: it never decides dedupe or collection, which run
    /// under the blob's lock ([`AssetBlobs::claim`],
    /// [`AssetBlobs::gc_release`]). Two unique-index probes.
    pub async fn by_sha1(
        &self,
        project: &ProjectId,
        sha1: &Sha1Hex,
    ) -> Result<Option<StoredBlob>, StoreError> {
        sqlx::query_as!(
            BlobColumns,
            r#"SELECT b.sha256, b.sha1, b.size, b.probe AS "probe: Json<Box<RawValue>>",
                      c.last_claimed
               FROM asset_blobs b
               JOIN asset_claims c ON c.sha256 = b.sha256 AND c.project_id = $1
               WHERE b.sha1 = $2 AND b.stored_at IS NOT NULL"#,
            project.as_str(),
            sha1.as_bytes().as_slice(),
        )
        .fetch_optional(&self.catalog.pool)
        .await?
        .map(StoredBlob::try_from)
        .transpose()
    }

    /// The asset `asset` in the dataset `scope` names, with the dataset's
    /// current ACL and asset access modes, in **one** statement (five
    /// unique-index probes, `O(log n)`): a cold CDN request needs no
    /// other. [`StoreError::ProjectNotFound`] or
    /// [`StoreError::DatasetNotFound`] when they do not exist.
    pub async fn in_dataset(
        &self,
        scope: &DatasetScope,
        asset: &AssetId,
    ) -> Result<AssetLookup, StoreError> {
        let document = asset.document_id().to_string();
        let row = sqlx::query_file!(
            "src/assets/lookup.sql",
            scope.project.as_str(),
            scope.dataset.as_str(),
            document,
            asset.sha1.as_bytes().as_slice(),
        )
        .fetch_optional(&self.catalog.pool)
        .await?
        .ok_or(StoreError::ProjectNotFound)?;
        let (Some(id), Some(acl_mode), Some(asset_access)) =
            (row.dataset_id, row.acl_mode, row.asset_access)
        else {
            return Err(StoreError::DatasetNotFound(scope.clone()));
        };
        let blob = match (row.sha256, row.sha1, row.size, row.last_claimed) {
            (Some(sha256), Some(sha1), Some(size), Some(last_claimed)) => Some(BlobColumns {
                sha256,
                sha1,
                size,
                probe: row.probe,
                last_claimed,
            }),
            (None, None, None, None) => None,
            // One outer-joined row: its NOT NULL columns are all set or
            // all NULL; anything else is a schema violation.
            _ => return Err(null_in_blob(document)),
        };
        let facts = AssetDocumentFacts {
            original_filename: row.original_filename,
            mime_type: row.mime_type,
        };
        let presence = match (row.document, blob) {
            (false, None) => AssetPresence::NoDocument,
            (true, None) => AssetPresence::NoBlob,
            (true, Some(blob)) => AssetPresence::Stored {
                blob: StoredBlob::try_from(blob)?,
                document: facts,
            },
            // The blob joins only on a document.
            (false, Some(_)) => return Err(null_in_blob(document)),
        };
        Ok(AssetLookup {
            dataset: DatasetHandle {
                id,
                scope: scope.clone(),
                acl_mode: decode("datasets.acl_mode", acl_mode)?,
            },
            asset_access: decode("datasets.asset_access", asset_access)?,
            presence,
        })
    }
}

/// The lookup row of `document` broke the outer join's all-or-nothing rule.
fn null_in_blob(document: String) -> StoreError {
    StoreError::InvalidStoredValue {
        column: "asset_blobs",
        value: document,
        reason: "NULL in a NOT NULL column".to_owned(),
    }
}

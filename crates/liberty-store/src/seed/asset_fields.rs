//! Staged `assets.json` entries for an [`ImportJob`]: binary `COPY` in
//! (`Store::stage_asset_fields`), one primary-key lookup per asset
//! (`Store::lookup_asset_fields`), and cleanup on completion
//! (`Store::clear_asset_fields`, `Store::finish_import_job`).
//!
//! Complexity: staging is `O(entries bytes)` time in `O(BATCH_BYTES + largest
//! entry)` memory; each lookup is `O(1)` (one primary-key probe on
//! `(job_id, family, sha1)`).
//!
//! Runtime statement (static text, decision `2026-12-12-sql-structure-rules`
//! rule 2 exception): binary `COPY` cannot be checked by `sqlx::query!`.

use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

use liberty_core::{AssetFamily, Limits, Sha1Hex};
use liberty_value::json_nul_at;
use tokio::task;
use uuid::Uuid;

use super::encode::batch::BATCH_BYTES;
use super::encode::copy::{BinaryRows, copy_in};
use super::job::{ImportError, ImportJob, with_locked_job};
use crate::documents::DocumentBody;
use crate::error::StoreError;
use crate::sqlstate::{constraint_name, is_unique_violation};
use crate::store::Store;

const COPY_ASSET_FIELDS: &str = "COPY public.import_asset_fields (job_id, family, sha1, fields) \
                                 FROM STDIN (FORMAT binary)";
const ASSET_FIELDS_PK: &str = "import_asset_fields_pkey";

/// Key of one `assets.json` entry (`<family>-<sha1>`): the primary-key
/// lookup within an [`ImportJob`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetFieldKey {
    /// Image or file (`image` / `file`).
    pub family: AssetFamily,
    /// The 20-byte SHA-1 of the asset's downloaded bytes.
    pub sha1: Sha1Hex,
}

impl fmt::Display for AssetFieldKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.family.prefix(), self.sha1)
    }
}

impl FromStr for AssetFieldKey {
    type Err = ImportError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let Some((family_text, sha1_text)) = text.split_once('-') else {
            return Err(ImportError::InvalidAssetFieldKey {
                input: text.to_owned(),
                reason: "expected `<image|file>-<40-char lowercase hex sha1>`".to_owned(),
            });
        };
        let family = match family_text {
            "image" => AssetFamily::Image,
            "file" => AssetFamily::File,
            _ => {
                return Err(ImportError::InvalidAssetFieldKey {
                    input: text.to_owned(),
                    reason: format!("unknown asset family {family_text:?}"),
                });
            }
        };
        let sha1: Sha1Hex =
            sha1_text
                .parse()
                .map_err(|error| ImportError::InvalidAssetFieldKey {
                    input: text.to_owned(),
                    reason: format!("invalid sha1: {error}"),
                })?;
        Ok(Self { family, sha1 })
    }
}

/// One staged `assets.json` entry: its `<family>-<sha1>` key and raw JSON
/// object text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedAssetFields {
    /// The `<family>-<sha1>` key.
    pub key: AssetFieldKey,
    /// Valid JSON object text (stored verbatim in
    /// `public.import_asset_fields.fields`).
    pub fields: DocumentBody,
}

/// One binary `COPY` batch of `public.import_asset_fields` rows.
struct EncodedBatch {
    count: usize,
    payload: Vec<u8>,
}

/// Validates one entry's size, JSON object shape, and absence of U+0000
/// (a `\u0000` escape: a literal one is not valid JSON). `O(entry bytes)`.
fn validate_entry(entry: &StagedAssetFields, key_text: &str) -> Result<(), StoreError> {
    let text = entry.fields.as_json();
    let limit = Limits::DEFAULT.import.max_document_bytes;
    if text.len() as u64 > limit {
        return Err(ImportError::AssetFieldsTooLarge {
            key: entry.key,
            bytes: text.len(),
            limit,
        }
        .into());
    }
    // `DocumentBody` holds valid JSON: an object is the text that opens
    // with `{`, so no parse is needed.
    if !text.trim_start().starts_with('{') {
        return Err(StoreError::InvalidDocument {
            id: key_text.to_owned(),
            reason: "staged asset fields must be a JSON object".to_owned(),
        });
    }
    if let Some(at) = json_nul_at(text) {
        return Err(StoreError::InvalidDocument {
            id: key_text.to_owned(),
            reason: format!("contains U+0000 at byte {at}, which cannot be stored"),
        });
    }
    Ok(())
}

/// Encodes up to `BATCH_BYTES` of `assets.json` entries into one binary `COPY`
/// payload, rejecting duplicate keys within the batch. `O(batch bytes)`.
fn encode_batch<I, E>(source: &mut I, job_id: Uuid) -> Result<Option<EncodedBatch>, StoreError>
where
    I: Iterator<Item = Result<StagedAssetFields, E>>,
    StoreError: From<E>,
{
    let mut rows = BinaryRows::with_capacity(BATCH_BYTES.min(64 << 10));
    let mut seen = HashSet::new();
    let mut count = 0usize;
    let mut bytes = 0usize;
    while bytes < BATCH_BYTES {
        let Some(entry) = source.next() else { break };
        let entry = entry?;
        if !seen.insert(entry.key) {
            return Err(ImportError::DuplicateAssetField {
                key: Some(entry.key),
            }
            .into());
        }
        let key_text = entry.key.to_string();
        validate_entry(&entry, &key_text)?;
        let text = entry.fields.as_json();
        rows.row(4);
        rows.uuid(job_id);
        rows.text(entry.key.family.prefix(), &key_text)?;
        rows.bytea(entry.key.sha1.as_bytes(), &key_text)?;
        rows.text(text, &key_text)?;
        bytes += text.len();
        count += 1;
    }
    Ok((count > 0).then(|| EncodedBatch {
        count,
        payload: rows.finish(),
    }))
}

/// Maps a unique-key violation on `import_asset_fields_pkey` (a duplicate
/// key across batches) into [`ImportError::DuplicateAssetField`].
fn map_copy_error(error: StoreError) -> StoreError {
    if let StoreError::Database(ref database) = error
        && is_unique_violation(database)
        && constraint_name(database) == Some(ASSET_FIELDS_PK)
    {
        return ImportError::DuplicateAssetField { key: None }.into();
    }
    error
}

impl Store {
    /// Stages `entries` (from `assets.json`) into `public.import_asset_fields`
    /// for `job` via binary `COPY` in bounded `BATCH_BYTES` batches. Replaces
    /// any previously staged rows for `job` so resume is idempotent.
    ///
    /// Complexity: `O(entries bytes)` time, `O(BATCH_BYTES + largest entry)`
    /// memory.
    pub async fn stage_asset_fields<I, E>(
        &self,
        job: &ImportJob,
        entries: I,
    ) -> Result<usize, StoreError>
    where
        I: IntoIterator<Item = Result<StagedAssetFields, E>>,
        I::IntoIter: Send + 'static,
        E: Send + 'static,
        StoreError: From<E>,
    {
        with_locked_job(&self.pool, job, async |tx| {
            let job_id = job.id.as_uuid();
            sqlx::query!(
                "DELETE FROM public.import_asset_fields WHERE job_id = $1",
                job_id,
            )
            .execute(&mut *tx)
            .await?;
            let mut source = entries.into_iter();
            let mut total = 0usize;
            loop {
                let (rest, batch) = task::spawn_blocking(move || {
                    let encoded = encode_batch(&mut source, job_id);
                    (source, encoded)
                })
                .await?;
                source = rest;
                let Some(batch) = batch? else { break };
                copy_in(tx, COPY_ASSET_FIELDS, batch.payload)
                    .await
                    .map_err(map_copy_error)?;
                total += batch.count;
            }
            Ok(total)
        })
        .await
    }

    /// Looks up the staged `assets.json` fields of one asset for `job`;
    /// refused once the job is finished (its rows are gone, so a second run
    /// of the same job would otherwise upload with no fields).
    ///
    /// Complexity: `O(1)` (one primary-key probe on `import_jobs` and one on
    /// `(job_id, family, sha1)`).
    pub async fn lookup_asset_fields(
        &self,
        job: &ImportJob,
        key: AssetFieldKey,
    ) -> Result<Option<DocumentBody>, StoreError> {
        let Some(row) = sqlx::query!(
            r#"SELECT j.finished_at IS NOT NULL AS "finished!", f.fields::text AS fields
                 FROM public.import_jobs j
                 LEFT JOIN public.import_asset_fields f
                   ON f.job_id = j.job_id AND f.family = $2 AND f.sha1 = $3
                WHERE j.job_id = $1"#,
            job.id.as_uuid(),
            key.family.prefix(),
            key.sha1.as_bytes().as_slice(),
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Err(ImportError::JobNotFound { id: job.id }.into());
        };
        if row.finished {
            return Err(ImportError::JobFinished { id: job.id }.into());
        }
        row.fields
            .map(|text| {
                DocumentBody::from_json(text).map_err(|error| StoreError::InvalidStoredValue {
                    column: "import_asset_fields.fields",
                    value: key.to_string(),
                    reason: error.to_string(),
                })
            })
            .transpose()
    }

    /// Deletes all staged `assets.json` rows for `job` under the dataset
    /// liveness and job locks (also done by [`Store::finish_import_job`]).
    ///
    /// Complexity: `O(staged entries)` range delete on the primary-key prefix
    /// `job_id`.
    pub async fn clear_asset_fields(&self, job: &ImportJob) -> Result<u64, StoreError> {
        with_locked_job(&self.pool, job, async |tx| {
            let result = sqlx::query!(
                "DELETE FROM public.import_asset_fields WHERE job_id = $1",
                job.id.as_uuid(),
            )
            .execute(tx)
            .await?;
            Ok(result.rows_affected())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::AssetFamily;

    use super::AssetFieldKey;

    #[test]
    fn parses_and_formats_asset_field_keys() {
        let hex = "0123456789abcdef0123456789abcdef01234567";
        let image: AssetFieldKey = format!("image-{hex}").parse().unwrap();
        assert_eq!(image.family, AssetFamily::Image);
        assert_eq!(image.to_string(), format!("image-{hex}"));
        let file: AssetFieldKey = format!("file-{hex}").parse().unwrap();
        assert_eq!(file.family, AssetFamily::File);
        assert_eq!(file.to_string(), format!("file-{hex}"));
        assert!(format!("video-{hex}").parse::<AssetFieldKey>().is_err());
        assert!("image-nothex".parse::<AssetFieldKey>().is_err());
    }
}

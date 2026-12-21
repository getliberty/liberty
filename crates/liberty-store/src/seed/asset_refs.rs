//! The asset ids an [`ImportJob`]'s written documents point at
//! (`public.import_asset_refs`): handed in with each document
//! ([`ImportDocument`]), recorded by the chunk writer in the chunk's own
//! transaction (`seed::chunk`), marked when their upload is refused
//! (`Store::record_failed_import_asset`), probed for `--missing`
//! (`Store::referenced_import_assets`, or one by one
//! `Store::is_import_asset_referenced` when they are too many to hold), and, after the uploads, the ones
//! the dataset still lacks in one anti-join (`Store::missing_import_assets`).
//! The importer holds at most a bounded id set, whatever the archive's size.
//!
//! Complexity: a probe or a mark is `O(1)` (primary key `(job_id,
//! asset_id)`); the anti-join is `O(refs of the job)` index probes on
//! `documents (dataset_id, id)`, returning at most `limit` ids.

use std::collections::HashSet;
use std::num::NonZeroUsize;

use liberty_core::AssetId;

use super::job::{ImportJob, with_locked_job};
use crate::catalog::decode;
use crate::documents::DocumentBody;
use crate::error::StoreError;
use crate::store::Store;

/// One document of a chunked import with the asset ids it points at (the
/// `_sanityAsset` pointers its importer restored). The chunk writer records
/// those of the documents it writes; a plain [`DocumentBody`] points at none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDocument {
    /// The document.
    pub body: DocumentBody,
    /// The asset ids it points at (repeats allowed).
    pub asset_refs: Vec<AssetId>,
}

impl From<DocumentBody> for ImportDocument {
    fn from(body: DocumentBody) -> Self {
        Self {
            body,
            asset_refs: Vec::new(),
        }
    }
}

/// The referenced assets a job's dataset lacks after its uploads
/// ([`Store::missing_import_assets`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MissingAssets {
    /// How many there are.
    pub total: u64,
    /// The first of them, in id order (at most the `limit` asked for).
    pub first: Vec<AssetId>,
}

impl Store {
    /// Marks `asset` as refused in this attempt (its upload failed; the importer
    /// reports why), so [`Store::missing_import_assets`] does not list it
    /// again. Under the dataset liveness and job locks.
    ///
    /// Complexity: `O(1)` (one primary-key upsert).
    pub async fn record_failed_import_asset(
        &self,
        job: &ImportJob,
        asset: &AssetId,
    ) -> Result<(), StoreError> {
        with_locked_job(&self.pool, job, async |tx| {
            sqlx::query!(
                "INSERT INTO public.import_asset_refs (job_id, asset_id, failed_attempt)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (job_id, asset_id) DO UPDATE SET failed_attempt = EXCLUDED.failed_attempt",
                job.id.as_uuid(),
                asset.to_string(),
                job.attempt,
            )
            .execute(tx)
            .await?;
            Ok(())
        })
        .await
    }

    /// Every asset the documents `job` wrote point at, or `None` when they
    /// are more than `limit`: then ask one by one
    /// ([`Store::is_import_asset_referenced`]).
    ///
    /// Complexity: one statement, `O(limit)` rows of the job's primary-key
    /// range.
    pub async fn referenced_import_assets(
        &self,
        job: &ImportJob,
        limit: u32,
    ) -> Result<Option<HashSet<AssetId>>, StoreError> {
        let ids = sqlx::query_scalar!(
            "SELECT asset_id FROM public.import_asset_refs
              WHERE job_id = $1 AND referenced
              LIMIT $2",
            job.id.as_uuid(),
            i64::from(limit) + 1,
        )
        .fetch_all(&self.pool)
        .await?;
        if !u32::try_from(ids.len()).is_ok_and(|found| found <= limit) {
            return Ok(None);
        }
        ids.into_iter()
            .map(asset_id)
            .collect::<Result<_, _>>()
            .map(Some)
    }

    /// Whether a document `job` wrote points at `asset` (`--missing`
    /// uploads only those, as `sanity dataset import`).
    ///
    /// Complexity: `O(1)` (one primary-key probe).
    pub async fn is_import_asset_referenced(
        &self,
        job: &ImportJob,
        asset: &AssetId,
    ) -> Result<bool, StoreError> {
        let referenced = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                 SELECT 1 FROM public.import_asset_refs
                  WHERE job_id = $1 AND asset_id = $2 AND referenced
               ) AS "referenced!""#,
            job.id.as_uuid(),
            asset.to_string(),
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(referenced)
    }

    /// The assets `job`'s written documents point at that are neither in
    /// its dataset nor refused during this attempt. Earlier
    /// uploads are retried, so only the current report can suppress a duplicate.
    ///
    /// Complexity: `O(refs of the job)` primary-key probes on `documents`;
    /// `count(*) OVER ()` makes PostgreSQL find and sort every missing
    /// ref (`O(m log m)` server-side, `m` missing) before the `LIMIT`;
    /// `O(limit)` rows reach this process.
    pub async fn missing_import_assets(
        &self,
        job: &ImportJob,
        limit: NonZeroUsize,
    ) -> Result<MissingAssets, StoreError> {
        let limit = i64::try_from(limit.get()).map_err(|error| StoreError::InvalidStoredValue {
            column: "import_asset_refs (limit)",
            value: limit.to_string(),
            reason: error.to_string(),
        })?;
        let rows = sqlx::query!(
            r#"SELECT r.asset_id AS "asset_id!", count(*) OVER () AS "total!"
                 FROM public.import_asset_refs r
                WHERE r.job_id = $1 AND r.referenced
                  AND r.failed_attempt IS DISTINCT FROM $4
                  AND NOT EXISTS (SELECT 1 FROM public.documents d
                                   WHERE d.dataset_id = $2 AND d.id = r.asset_id)
                ORDER BY r.asset_id
                LIMIT $3"#,
            job.id.as_uuid(),
            job.ds.id,
            limit,
            job.attempt,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut missing = MissingAssets::default();
        for row in rows {
            missing.total = decode_total(row.total)?;
            missing.first.push(asset_id(row.asset_id)?);
        }
        Ok(missing)
    }
}

fn asset_id(stored: String) -> Result<AssetId, StoreError> {
    decode("import_asset_refs.asset_id", stored)
}

fn decode_total(total: i64) -> Result<u64, StoreError> {
    u64::try_from(total).map_err(|error| StoreError::InvalidStoredValue {
        column: "import_asset_refs (count)",
        value: total.to_string(),
        reason: error.to_string(),
    })
}

//! Opening an import job: a new one, or `--resume <job>` from its last
//! committed checkpoint (`liberty-store/src/seed/job`). Opening the job
//! checks [`ImportOptions::shaping`] and refuses changes
//! (`ImportError::ShapingMismatch`).
//!
//! A resumed run reads the archive again. The store verifies the SHA-256
//! of the committed prefix of prepared documents and skips those writes.
//! A changed prefix is refused (`ImportError::PrefixMismatch`). Restoring
//! missing files is supported. New uploads read this attempt's `assets.json`,
//! while completed uploads keep their original metadata (`Created::Existing`).

use liberty_store::{DatasetHandle, ImportError, ImportJob, Store, StoreError};

use crate::options::ImportOptions;
use crate::{Error, Result};

/// The job `options` names, or a new one, with the chunk size of
/// `options.limits`. `O(1)`: one primary-key insert or lookup.
pub(crate) async fn open_job(
    store: &Store,
    ds: &DatasetHandle,
    options: &ImportOptions,
) -> Result<ImportJob> {
    let shaping = options.shaping();
    let job = store
        .import_job_with(ds, options.mode, &shaping, options.resume)
        .await
        .map_err(|error| match error {
            StoreError::Import(ImportError::ShapingMismatch { .. }) => {
                Error::ResumeOptionsDiffer { source: error }
            }
            other => other.into(),
        })?;
    Ok(job.with_chunk_bytes(options.limits.chunk_bytes))
}

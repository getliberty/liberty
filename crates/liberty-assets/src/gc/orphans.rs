//! Deletes the derivatives of sources that are gone: `derived/<sha256>/`
//! with no `blobs/<sha256>` beside it.
//!
//! # Why they exist, and why deleting them is safe (human review)
//!
//! The transform cache writes a derivative in the background after the
//! response (`cache/derived.rs`), with no catalog check. A render that read
//! its source before the GC marked it can finish that write after the
//! GC's `delete_prefix`; once the source's row is gone nothing lists that
//! prefix again, so without this step the object would stay forever.
//!
//! Every derivative is rendered from `blobs/<sha256>`, so one whose
//! original is missing has no source to serve. A derivative is a cache
//! entry: deleting one never loses data, the next request renders it again.
//! A source uploaded again between the check and the delete only loses
//! derivatives it renders again.
//!
//! # Cost
//!
//! Per sweep: one page of `derived/` (at most `batch` objects, or `batch`
//! source directories on the filesystem; `BlobStore::derived_sources`),
//! resumed where the previous sweep's page ended and wrapping at the end;
//! one `contains` per distinct source listed and one prefix delete per
//! orphan.

use liberty_core::Sha256Hex;

use super::report::{GcReport, GcStopped, OrphanFailure};
use super::sweeper::{GcPolicy, StoreHealth};
use crate::blob::{BlobError, BlobKey, BlobPrefix, BlobStore, DerivedCursor};

/// Deletes the orphaned derivatives of the next page of sources after
/// `cursor`, and moves `cursor` on. A failed check or delete is recorded
/// and the rest still run, unless the store counts as down.
pub(super) async fn sweep<B: BlobStore>(
    blobs: &B,
    policy: GcPolicy,
    cursor: &mut Option<DerivedCursor>,
    report: &mut GcReport,
    health: &mut StoreHealth,
) -> Result<(), GcStopped> {
    let page = blobs
        .derived_sources(cursor.as_ref(), policy.batch_len())
        .await
        .map_err(GcStopped::Derived)?;
    *cursor = page.next;
    for source in page.sources {
        let outcome = delete_if_orphan(blobs, &source).await;
        let down = health.request(outcome.as_ref().err());
        match outcome {
            Ok(Orphan::Deleted) => report.orphans_deleted += 1,
            Ok(Orphan::HasSource) => {}
            Err(cause) => report.orphan_failures.push(OrphanFailure { source, cause }),
        }
        if let Some(consecutive) = down {
            return Err(GcStopped::BlobStoreUnavailable { consecutive });
        }
    }
    Ok(())
}

/// The sources among the next page after `cursor` whose original is gone
/// (a dry run: nothing is deleted).
pub(super) async fn find<B: BlobStore>(
    blobs: &B,
    policy: GcPolicy,
    cursor: Option<&DerivedCursor>,
) -> Result<Vec<Sha256Hex>, GcStopped> {
    let page = blobs
        .derived_sources(cursor, policy.batch_len())
        .await
        .map_err(GcStopped::Derived)?;
    let mut orphans = Vec::new();
    for source in page.sources {
        match blobs.contains(&BlobKey::blob(&source)).await {
            Ok(true) => {}
            Ok(false) => orphans.push(source),
            Err(cause) => {
                return Err(GcStopped::OrphanCheck {
                    sha256: source,
                    cause,
                });
            }
        }
    }
    Ok(orphans)
}

/// What [`delete_if_orphan`] found.
enum Orphan {
    Deleted,
    HasSource,
}

async fn delete_if_orphan<B: BlobStore>(
    blobs: &B,
    source: &Sha256Hex,
) -> Result<Orphan, BlobError> {
    if blobs.contains(&BlobKey::blob(source)).await? {
        return Ok(Orphan::HasSource);
    }
    blobs.delete_prefix(&BlobPrefix::derived_of(source)).await?;
    Ok(Orphan::Deleted)
}

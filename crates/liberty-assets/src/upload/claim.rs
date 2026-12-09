//! Claiming the blob of an upload ([`claim_blob`]), the first step of the
//! store's protocol (`liberty-store/src/assets/blobs.rs`): claim → put
//! (on `New`) → `mark_stored` → document commit. The claim before the put
//! keeps garbage collection away from the blob; the mark after it means
//! nothing trusts bytes a crashed put never wrote.

use std::time::Duration;

use liberty_core::{Backoff, Limits, ProjectId};
use tokio::time::Instant;

use crate::catalog::{AssetCatalog, BlobClaim, BlobFacts};
use crate::error::AssetError;

/// The first wait after a `Deleting` answer.
/// A collection deletes one blob's objects in well under a second, so the
/// first retries are quick.
const FIRST_WAIT: Duration = Duration::from_millis(10);
/// The waits between two claims: [`FIRST_WAIT`] doubling to 1 s. No
/// jitter: the claims of one upload are paced against its own deadline
/// (one claim lands just past it, the takeover point for a staged body),
/// and concurrent uploads of one blob are few.
const CLAIM_WAITS: Backoff = Backoff::doubling(FIRST_WAIT, Duration::from_secs(1));

/// What the upload must do after its claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Claimed {
    /// Store the bytes, then mark them stored.
    Put,
    /// The bytes are stored: no put.
    Stored,
}

/// Where an upload's bytes are while its claim waits for a deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Waiting {
    /// Staged in the blob store (a file): nothing held in memory.
    Staged,
    /// Buffered under the upload memory (an image).
    Buffered,
}

impl Waiting {
    /// How long a claim retries a `Deleting` blob: until twice
    /// `gc_delete_deadline`, when a claim takes an abandoned deletion over;
    /// a buffered body at most the request budget (`http.request_timeout`),
    /// so a slow deletion cannot pin the upload memory for longer than one
    /// request may take.
    fn longest(self, limits: &Limits) -> Duration {
        let takeover = limits.assets.gc_delete_deadline.saturating_mul(2);
        match self {
            Self::Staged => takeover,
            Self::Buffered => takeover.min(limits.http.request_timeout),
        }
    }
}

/// `project` claims `blob`. While garbage collection deletes the blob's
/// objects (`Deleting`) the claim is retried for [`Waiting::longest`];
/// a `Deleting` answer past that is [`AssetError::Busy`] (503), and the
/// client's retry claims again (past the takeover point, an abandoned
/// deletion is taken over). A blob with the same SHA-1 and other bytes is
/// [`AssetError::HashCollision`] (409).
pub(super) async fn claim_blob<C: AssetCatalog>(
    catalog: &C,
    project: &ProjectId,
    blob: &BlobFacts,
    limits: &Limits,
    waiting: Waiting,
) -> Result<Claimed, AssetError> {
    let gc_delete_deadline = limits.assets.gc_delete_deadline;
    let give_up = waiting.longest(limits);
    let started = Instant::now();
    let mut waits = CLAIM_WAITS.retry();
    loop {
        match catalog.claim(project, blob, gc_delete_deadline).await? {
            BlobClaim::New => return Ok(Claimed::Put),
            BlobClaim::Existing => return Ok(Claimed::Stored),
            BlobClaim::Collision { existing_sha256 } => {
                tracing::warn!(
                    sha1 = %blob.sha1,
                    sha256 = %blob.sha256,
                    %existing_sha256,
                    "upload refused: SHA-1 collision with a stored blob"
                );
                return Err(AssetError::HashCollision);
            }
            BlobClaim::Deleting => {
                let waited = started.elapsed();
                if waited > give_up {
                    return Err(AssetError::Busy);
                }
                // One claim lands just past the point of giving up (for a
                // staged body, the takeover point).
                let to_takeover = give_up.saturating_sub(waited) + FIRST_WAIT;
                tokio::time::sleep(waits.next_delay().min(to_takeover)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::{Future, Ready, ready};
    use std::sync::Mutex;
    use std::time::Duration;

    use liberty_core::{GcGrace, Limits, ProjectId, Sha1Hex, Sha256Hex};
    use tokio::time::Instant;

    use super::{Waiting, claim_blob};
    use crate::blob::{BlobDeleter, BlobError};
    use crate::catalog::{
        AssetCatalog, BlobClaim, BlobFacts, BlobGcVerdict, CatalogError, GcClaim, GcObjectsError,
        GcScan,
    };
    use crate::error::AssetError;

    /// A catalog whose blob is always being deleted; it records when each
    /// claim came, relative to `started`.
    struct AlwaysDeleting {
        started: Instant,
        claims: Mutex<Vec<Duration>>,
    }

    type Release = Result<Result<BlobGcVerdict, GcObjectsError<BlobError>>, CatalogError>;

    /// The answer of a catalog method a claim never calls.
    fn never<T>() -> Ready<T> {
        unreachable!("a blob claim calls only `claim`")
    }

    impl AssetCatalog for AlwaysDeleting {
        type Cursor = ();

        fn claim(
            &self,
            _: &ProjectId,
            _: &BlobFacts,
            _: Duration,
        ) -> impl Future<Output = Result<BlobClaim, CatalogError>> + Send {
            self.claims.lock().unwrap().push(self.started.elapsed());
            ready(Ok(BlobClaim::Deleting))
        }

        fn mark_stored(
            &self,
            _: &ProjectId,
            _: &Sha256Hex,
        ) -> impl Future<Output = Result<(), CatalogError>> + Send {
            never()
        }

        fn blob_by_sha1(
            &self,
            _: &ProjectId,
            _: &Sha1Hex,
        ) -> impl Future<Output = Result<Option<BlobFacts>, CatalogError>> + Send {
            never()
        }

        fn gc_candidates(
            &self,
            _: GcGrace,
            _: Option<&()>,
            _: u32,
        ) -> impl Future<Output = Result<GcScan<()>, CatalogError>> + Send {
            never()
        }

        fn gc_abandoned(
            &self,
            _: Duration,
            _: u32,
        ) -> impl Future<Output = Result<Vec<Sha256Hex>, CatalogError>> + Send {
            never()
        }

        fn gc_release(
            &self,
            _: &GcClaim,
            _: GcGrace,
            _: Duration,
            _: &dyn BlobDeleter,
        ) -> impl Future<Output = Release> + Send {
            never()
        }

        fn gc_resume(
            &self,
            _: &Sha256Hex,
            _: Duration,
            _: &dyn BlobDeleter,
        ) -> impl Future<Output = Release> + Send {
            never()
        }
    }

    /// The claim instants (ms after the first) of an upload that waits
    /// with `waiting` for a deletion that never ends, under a 1 s
    /// `gc_delete_deadline` (takeover at 2 s) and a 1.5 s request budget.
    async fn claim_instants(waiting: Waiting) -> Vec<u128> {
        let mut limits = Limits::DEFAULT;
        limits.assets.gc_delete_deadline = Duration::from_secs(1);
        limits.http.request_timeout = Duration::from_millis(1_500);
        let catalog = AlwaysDeleting {
            started: Instant::now(),
            claims: Mutex::new(Vec::new()),
        };
        let blob = BlobFacts {
            sha256: Sha256Hex::from_bytes([1; 32]),
            sha1: Sha1Hex::from_bytes([1; 20]),
            size: 1,
            probe: None,
        };
        let project: ProjectId = "p1".parse().unwrap();
        let outcome = claim_blob(&catalog, &project, &blob, &limits, waiting).await;
        assert!(matches!(outcome, Err(AssetError::Busy)), "{outcome:?}");
        let claims = catalog.claims.into_inner().unwrap();
        claims.iter().map(Duration::as_millis).collect()
    }

    /// 10 ms doubling to 1 s, and one claim lands 10 ms past the takeover
    /// point (twice the deadline).
    #[tokio::test(start_paused = true)]
    async fn a_staged_claim_retries_until_just_past_the_takeover() {
        assert_eq!(
            claim_instants(Waiting::Staged).await,
            [0, 10, 30, 70, 150, 310, 630, 1_270, 2_010]
        );
    }

    /// The same schedule, cut at the request budget.
    #[tokio::test(start_paused = true)]
    async fn a_buffered_claim_retries_until_just_past_the_request_budget() {
        assert_eq!(
            claim_instants(Waiting::Buffered).await,
            [0, 10, 30, 70, 150, 310, 630, 1_270, 1_510]
        );
    }
}

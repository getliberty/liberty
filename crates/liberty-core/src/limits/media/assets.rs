//! Budgets of the asset service (with its typed GC grace period), its blob
//! store client, and the machine-scaled counts it uses.
//! Their defaults: [`AssetLimits::DEFAULT`], [`BlobTransportLimits::DEFAULT`].

use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::time::Duration;

/// Budgets of the asset service (`liberty-assets`). Sizes in bytes. The
/// defaults are owner rulings (M4 plan, Q10); Sanity's own limits are
/// unrecorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetLimits {
    /// Largest image upload; larger is 413 the moment the count passes it
    /// (the body is counted while streaming, `Content-Length` is not
    /// trusted).
    pub max_image_upload_bytes: u64,
    /// Largest file upload, enforced the same way.
    pub max_file_upload_bytes: u64,
    /// Largest encoded transform output cached in and read back from L2.
    pub max_derived_bytes: u64,
    /// Bytes all uploads together may hold in memory at once.
    pub upload_memory_bytes: u64,
    /// Bytes all running image decodes may hold together, each weighed by
    /// its estimated peak heap (`liberty-image`'s decode peak table):
    /// permits alone cannot bound memory, since one decode may need 1000×
    /// another. At least one decode at the per-request budget (pixel limit
    /// × 4 bytes) must fit: `liberty-assets`' `ComputePool::new`, the one
    /// owner of this budget, refuses less.
    pub decode_memory_bytes: u64,
    /// Image transforms running at once.
    pub compute_permits: Parallelism,
    /// Image transforms waiting for a permit; more are shed with 503.
    pub compute_queue: Parallelism,
    /// Bytes of transformed images kept in the in-process cache.
    pub l1_cache_bytes: u64,
    /// How long a served asset's "document exists" answer is reused: a
    /// deleted asset stops being served within this time.
    pub asset_index_ttl: Duration,
    /// Bytes of served-asset locations the asset index keeps (a few
    /// hundred bytes each: its key, the blob's facts and the document's
    /// file name and type); the least useful are evicted first.
    pub asset_index_bytes: u64,
    /// Interval between blob garbage-collection sweeps.
    pub gc_period: Duration,
    /// How long an unreferenced blob is kept after its last claim (covers
    /// restoring a recently deleted asset document from history, and every
    /// upload between its claim and its document commit).
    pub gc_grace: GcGrace,
    /// How long garbage collection waits for one blob's objects to be
    /// deleted before it gives up (the blob stays marked; twice this, the
    /// mark counts as abandoned).
    pub gc_delete_deadline: Duration,
    /// Age after which an unfinished staging upload is deleted; must
    /// exceed the longest upload ([`Limits::check_staging_age`](crate::limits::Limits::check_staging_age)).
    pub staging_max_age: StagingMaxAge,
    /// How much one garbage-collection sweep may do.
    pub gc_batch: GcBatch,
    /// Object deletes in a row that time out or find the blob store
    /// unavailable after which a sweep stops instead of spending one
    /// `gc_delete_deadline` on every remaining blob (each stays marked; a
    /// later sweep resumes it). Small enough to stop soon, large enough to
    /// tell a down store from one slow object.
    pub gc_store_down_after: NonZeroU32,
    /// The S3 blob store client's transport budgets.
    pub blob: BlobTransportLimits,
}

impl AssetLimits {
    /// The defaults (`Limits::DEFAULT.assets`).
    pub const DEFAULT: Self = Self {
        max_image_upload_bytes: 100 << 20,
        max_file_upload_bytes: 2 << 30,
        max_derived_bytes: 100 << 20,
        upload_memory_bytes: 512 << 20,
        decode_memory_bytes: 2 << 30,
        // `MIN` is 1; `NonZeroU32::new` is not usable in a `const`
        // without `unwrap`.
        compute_permits: Parallelism::PerCore(NonZeroU32::MIN),
        compute_queue: Parallelism::PerCore(NonZeroU32::MIN.saturating_add(3)),
        l1_cache_bytes: 256 << 20,
        asset_index_ttl: Duration::from_secs(5),
        asset_index_bytes: 16 << 20,
        gc_period: Duration::from_hours(1),
        gc_grace: GcGrace::DEFAULT,
        gc_delete_deadline: Duration::from_secs(60),
        staging_max_age: StagingMaxAge::DEFAULT,
        gc_batch: GcBatch::DEFAULT,
        gc_store_down_after: NonZeroU32::MIN.saturating_add(2),
        blob: BlobTransportLimits::DEFAULT,
    };

    /// Checks that the upload memory holds one image upload of the largest
    /// size: an image body is buffered whole, so a smaller memory would
    /// refuse every large image with 503.
    pub fn check_upload_memory(&self) -> Result<(), UploadMemoryBelowImageCap> {
        if self.upload_memory_bytes >= self.max_image_upload_bytes {
            Ok(())
        } else {
            Err(UploadMemoryBelowImageCap {
                upload_memory_bytes: self.upload_memory_bytes,
                max_image_upload_bytes: self.max_image_upload_bytes,
            })
        }
    }
}

/// `assets.upload_memory_bytes` is below `assets.max_image_upload_bytes`
/// ([`AssetLimits::check_upload_memory`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "assets.upload_memory_bytes ({upload_memory_bytes}) is below assets.max_image_upload_bytes \
     ({max_image_upload_bytes}): one image upload buffers its whole body; raise \
     upload_memory_bytes or lower max_image_upload_bytes"
)]
pub struct UploadMemoryBelowImageCap {
    /// The configured upload memory.
    pub upload_memory_bytes: u64,
    /// The configured image upload cap.
    pub max_image_upload_bytes: u64,
}

/// [`AssetLimits::gc_grace`]: at least [`GcGrace::MIN`], so no
/// configuration can collect a blob while an upload or a history restore
/// may still commit a document naming it; at most [`GcGrace::MAX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GcGrace(Duration);

impl GcGrace {
    /// The default: seven days.
    pub const DEFAULT: Self = Self(Duration::from_hours(7 * 24));
    /// The floor: one day.
    pub const MIN: Duration = Duration::from_hours(24);
    /// The ceiling: ten years (keeps every interval PostgreSQL computes in
    /// range).
    pub const MAX: Duration = Duration::from_hours(24 * 3653);

    /// `grace`, if it lies within [`Self::MIN`]`..=`[`Self::MAX`].
    pub const fn new(grace: Duration) -> Result<Self, GcGraceError> {
        if grace.as_nanos() < Self::MIN.as_nanos() {
            Err(GcGraceError::TooShort(grace))
        } else if grace.as_nanos() > Self::MAX.as_nanos() {
            Err(GcGraceError::TooLong(grace))
        } else {
            Ok(Self(grace))
        }
    }

    /// The grace period.
    pub const fn get(self) -> Duration {
        self.0
    }
}

/// [`AssetLimits::gc_batch`]: how much one sweep may do (claims scanned,
/// abandoned deletions taken up, staging objects deleted; each at most
/// this many), so a sweep's cost scales with the batch, not the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GcBatch(NonZeroU32);

impl GcBatch {
    /// The default: 1000 of each per sweep (hourly sweeps reach a million
    /// old claims in six weeks; raise it for larger catalogs).
    // `NonZeroU32::new` is not usable in a `const` without `unwrap`.
    pub const DEFAULT: Self = Self(NonZeroU32::MIN.saturating_add(999));

    /// A batch of `size`.
    pub const fn new(size: NonZeroU32) -> Self {
        Self(size)
    }

    /// The batch size.
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

/// Age after which the GC deletes an unfinished staging upload, never
/// below [`StagingMaxAge::MIN`]. The age is the store's `LastModified`
/// (the store's clock) compared with this host's clock, so it must be far
/// larger than the skew between the two: an age near the skew would delete
/// an upload that is about to be promoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StagingMaxAge(Duration);

impl StagingMaxAge {
    /// The floor: hours above any clock skew a working store has (seconds),
    /// and above the time between staging an upload and promoting it.
    pub const MIN: Duration = Duration::from_hours(1);
    /// The default: one day.
    pub const DEFAULT: Self = Self(Duration::from_hours(24));

    /// `age`, or [`StagingAgeTooShort`] below [`Self::MIN`].
    pub const fn new(age: Duration) -> Result<Self, StagingAgeTooShort> {
        if age.as_nanos() < Self::MIN.as_nanos() {
            return Err(StagingAgeTooShort(age));
        }
        Ok(Self(age))
    }

    /// The age.
    pub const fn get(self) -> Duration {
        self.0
    }
}

/// A [`GcGrace`] outside its bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GcGraceError {
    /// Shorter than [`GcGrace::MIN`].
    #[error("gc grace {0:?} is shorter than the minimum of one day")]
    TooShort(Duration),
    /// Longer than [`GcGrace::MAX`].
    #[error("gc grace {0:?} is longer than the maximum of ten years")]
    TooLong(Duration),
}

/// A staging GC age below [`StagingMaxAge::MIN`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the staging GC age {0:?} is below its floor of {min:?}: it compares the store's clock with \
     this host's, so it must be far larger than their skew",
    min = StagingMaxAge::MIN
)]
pub struct StagingAgeTooShort(pub Duration);

/// Deadlines and bounds of the blob store client: a stalled store fails a
/// request instead of holding it (and its memory) forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlobTransportLimits {
    /// Opening a TCP connection.
    pub connect_timeout: Duration,
    /// From the request sent (body included) to the response head.
    pub response_timeout: Duration,
    /// Longest silence between two frames of a response body.
    pub read_idle_timeout: Duration,
    /// Slowest request-body upload accepted, in bytes per second: a part of
    /// `n` bytes may take `response_timeout + n / min_upload_rate`.
    pub min_upload_rate: NonZeroU64,
    /// TCP keepalive probe interval, so a half-open connection is noticed.
    pub tcp_keepalive: Duration,
    /// How long an idle pooled connection is kept.
    pub pool_idle_timeout: Duration,
    /// Retries of one failed request (5xx, timeouts, broken connections);
    /// 0 turns retries off.
    pub max_retries: usize,
    /// No retry starts this long after a request's first attempt.
    pub retry_timeout: Duration,
    /// Aborts of cancelled multipart uploads running at once, detached
    /// from their request; each holds up to one part. Beyond it, the
    /// bucket's lifecycle rule removes the parts.
    pub max_detached_aborts: usize,
}

impl BlobTransportLimits {
    /// The defaults (`Limits::DEFAULT.assets.blob`).
    pub const DEFAULT: Self = Self {
        connect_timeout: Duration::from_secs(5),
        response_timeout: Duration::from_secs(30),
        read_idle_timeout: Duration::from_secs(30),
        // 256 KiB/s (`NonZeroU64::new` is not usable in a `const` without
        // `unwrap`).
        min_upload_rate: NonZeroU64::MIN.saturating_add((256 << 10) - 1),
        tcp_keepalive: Duration::from_secs(60),
        pool_idle_timeout: Duration::from_secs(90),
        max_retries: 10,
        retry_timeout: Duration::from_mins(3),
        // At most 4 parts (20 MiB) held by aborts nobody waits for.
        max_detached_aborts: 4,
    };
}

/// A count of workers or slots that scales with the machine: the
/// defaults cannot know the core count, the server resolves it once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Parallelism {
    /// This many per available core.
    PerCore(NonZeroU32),
    /// Exactly this many, whatever the machine.
    Fixed(NonZeroU32),
}

impl Parallelism {
    /// The count on a machine with `cores` available cores (saturating).
    pub const fn resolve(self, cores: NonZeroUsize) -> NonZeroUsize {
        match self {
            Self::PerCore(per_core) => cores.saturating_mul(widen(per_core)),
            Self::Fixed(count) => widen(count),
        }
    }
}

/// `n` as a `NonZeroUsize` (saturating on a 16-bit target).
const fn widen(n: NonZeroU32) -> NonZeroUsize {
    NonZeroUsize::MIN.saturating_add(n.get() as usize - 1)
}

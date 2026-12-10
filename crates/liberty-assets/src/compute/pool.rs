//! `ComputePool`: transforms on the blocking pool, one permit per
//! `compute_permits`.
//!
//! A job passes three gates, always in this order (one order, so no two
//! jobs can deadlock on them):
//!
//! 1. admission (`shed`): a slot of `compute_permits + compute_queue`, or
//!    [`AssetError::Busy`] at once;
//! 2. memory: its estimated peak heap from the process-wide
//!    `decode_memory_bytes` (permits alone cannot bound memory: one decode
//!    may need 1000× another), waiting until it fits;
//! 3. CPU: one of `compute_permits`.
//!
//! The first two are [`ComputePool::admit`]: a caller that must read its
//! input first (a render reads the source blob) takes them before that
//! read, so a shed request reads nothing and the input's bytes are counted
//! against the memory budget while they are held. [`Admitted::run`] then
//! takes the CPU permit. [`ComputePool::run`] is both steps at once.
//!
//! The work then runs on tokio's blocking pool, holding all three until it
//! returns. A caller that goes away while waiting gives its gates back at
//! once; one that goes away while the work runs leaves them held until the
//! work returns, so the counts always match the CPU and memory in use.
//! Each gate is O(1) per job (FIFO semaphores).

use std::num::NonZeroUsize;
use std::sync::Arc;

use liberty_core::Limits;
use liberty_image::exec::{ExecError, decode_budget};
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};

use super::gate::{ByteGate, BytePermit, Refused};
use super::shed::{Admission, admission_slots};
use crate::error::AssetError;

/// The bounded CPU pool for image work (transforms and upload metadata).
#[derive(Debug)]
pub struct ComputePool {
    admission: Admission,
    memory: ByteGate,
    cpu: Arc<Semaphore>,
}

impl ComputePool {
    /// The estimated peak of one decode at the per-request pixel limit
    /// (`limits.image.max_input_pixels`): the least decode memory a pool
    /// accepts, and the decode floor of the server's memory plan
    /// (`liberty_core::AssetDemand`). `O(1)`.
    pub fn one_decode_bytes(limits: &Limits) -> u64 {
        decode_budget(limits.image.max_input_pixels)
    }

    /// A pool within `limits.assets` (`compute_permits`, `compute_queue`,
    /// `decode_memory_bytes`) on a machine with `cores` cores; the pool is
    /// the one owner of the decode memory budget.
    ///
    /// # Errors
    ///
    /// [`DecodeMemoryBelowOneDecode`] when the decode memory, as the pool
    /// counts it, cannot hold one decode at the per-request pixel limit
    /// (`limits.image.max_input_pixels`): every large but legal image would
    /// be refused as if it were invalid.
    pub fn new(limits: &Limits, cores: NonZeroUsize) -> Result<Self, DecodeMemoryBelowOneDecode> {
        let assets = &limits.assets;
        let memory = ByteGate::new(assets.decode_memory_bytes);
        let one_decode_bytes = Self::one_decode_bytes(limits);
        if !memory.fits(one_decode_bytes) {
            return Err(DecodeMemoryBelowOneDecode {
                decode_memory_bytes: memory.capacity_bytes(),
                one_decode_bytes,
            });
        }
        let permits = assets.compute_permits.resolve(cores);
        let slots = admission_slots(assets, cores);
        Ok(Self {
            admission: Admission::new(slots.get()),
            memory,
            cpu: Arc::new(Semaphore::new(permits.get())),
        })
    }

    /// Runs `work`, whose estimated peak heap is `peak_bytes`
    /// (`Action::Render::peak_bytes` for a render,
    /// `AssetMeta::admit_decode(..).peak_bytes` for upload metadata), on the
    /// blocking pool once it is admitted and its memory and a CPU permit
    /// are free: [`ComputePool::admit`], then [`Admitted::run`].
    ///
    /// # Errors
    ///
    /// Those of [`ComputePool::admit`] and [`Admitted::run`].
    pub async fn run<T, F>(&self, peak_bytes: u64, work: F) -> Result<T, AssetError>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        self.admit(peak_bytes).await?.run(work).await
    }

    /// The first two gates for a job whose peak heap is `peak_bytes`: an
    /// admission slot (refused at once when the queue is full), then its
    /// memory (waiting until it fits). Take it before reading the job's
    /// input, and count the input in `peak_bytes`.
    ///
    /// # Errors
    ///
    /// [`AssetError::Busy`] when the queue is full (nothing waits), or when
    /// the pool is closed before the memory is granted;
    /// [`AssetError::InvalidImage`] with [`ExecError::MemoryLimit`] when
    /// `peak_bytes` exceeds the whole memory budget (it could never run).
    pub async fn admit(&self, peak_bytes: u64) -> Result<Admitted, AssetError> {
        let refused = |why| match why {
            Refused::OverCapacity => AssetError::InvalidImage(ExecError::MemoryLimit {
                needed: peak_bytes,
                limit: self.memory.capacity_bytes(),
            }),
            Refused::Full | Refused::Closed => AssetError::Busy,
        };
        // Checked before admission: a job that can never fit is not shed.
        if !self.memory.fits(peak_bytes) {
            return Err(refused(Refused::OverCapacity));
        }
        let slot = self.admission.admit()?;
        let memory = self.memory.acquire(peak_bytes).await.map_err(refused)?;
        Ok(Admitted {
            slot,
            memory,
            cpu: Arc::clone(&self.cpu),
        })
    }

    /// Closes the pool (graceful shutdown): jobs waiting for a gate, and
    /// every later job, end with [`AssetError::Busy`]; running work finishes.
    pub fn close(&self) {
        self.admission.close();
        self.memory.close();
        self.cpu.close();
    }

    /// Jobs the pool admits at once, running and waiting
    /// (`compute_permits + compute_queue`); one more is refused with
    /// [`AssetError::Busy`].
    pub const fn capacity(&self) -> usize {
        self.admission.capacity()
    }

    /// Jobs admitted and not finished (running or waiting).
    pub fn admitted(&self) -> usize {
        self.admission.admitted()
    }

    /// Total jobs admitted into the pool so far (cumulative).
    pub fn total_admitted(&self) -> u64 {
        self.admission.total_admitted()
    }

    /// Jobs refused with [`AssetError::Busy`] so far.
    pub fn shed(&self) -> u64 {
        self.admission.shed()
    }
}

/// `assets.decode_memory_bytes` cannot hold one decode at
/// `image.max_input_pixels` ([`ComputePool::new`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "assets.decode_memory_bytes ({decode_memory_bytes} as whole KiB) cannot hold one decode at \
     image.max_input_pixels ({one_decode_bytes} bytes): raise decode_memory_bytes or lower \
     max_input_pixels"
)]
pub struct DecodeMemoryBelowOneDecode {
    /// The decode memory, as the pool counts it (whole KiB).
    pub decode_memory_bytes: u64,
    /// One decode at the pixel limit: 8-bit RGBA plus the decoder tables.
    pub one_decode_bytes: u64,
}

/// A job past admission and holding its memory ([`ComputePool::admit`]).
/// Dropping it gives both back.
#[derive(Debug)]
pub struct Admitted {
    slot: OwnedSemaphorePermit,
    memory: BytePermit,
    cpu: Arc<Semaphore>,
}

impl Admitted {
    /// Runs `work` on the blocking pool once a CPU permit is free.
    ///
    /// # Errors
    ///
    /// [`AssetError::Busy`] when the pool is closed or the runtime shuts
    /// down before the work starts; [`AssetError::Panicked`] when `work`
    /// panics (its gates are returned).
    pub async fn run<T, F>(self, work: F) -> Result<T, AssetError>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let cpu = self.cpu.acquire_owned().await.map_err(closed)?;
        // The gates move into the task: a caller cancelled while the work
        // runs leaves them held until the work returns (or unwinds: they
        // drop with the closure either way).
        let gates = (cpu, self.memory, self.slot);
        let handle = tokio::task::spawn_blocking(move || {
            let output = work();
            drop(gates);
            output
        });
        handle.await.map_err(AssetError::from_join)
    }
}

/// A gate refuses only once [`ComputePool::close`] closed it: the job is
/// refused like one beyond the queue, 503 (`AcquireError` carries nothing
/// but "closed").
fn closed(_: AcquireError) -> AssetError {
    AssetError::Busy
}

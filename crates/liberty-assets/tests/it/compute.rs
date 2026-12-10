//! The compute pool: CPU permits, the decode-memory budget, shedding and
//! cancellation.

use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, mpsc};
use std::time::Duration;

use liberty_assets::{AssetError, ComputePool, DecodeMemoryBelowOneDecode};
use liberty_core::{AssetLimits, ImageLimits, Limits, Parallelism};
use liberty_image::exec::{ExecError, decode_budget};

const MIB: u64 = 1 << 20;

/// `memory` bytes of decode memory under a pixel limit small enough for
/// it (these jobs decode nothing).
fn pool(permits: u32, queue: u32, memory: u64) -> Arc<ComputePool> {
    let limits = Limits {
        assets: AssetLimits {
            compute_permits: Parallelism::Fixed(NonZeroU32::new(permits).unwrap()),
            compute_queue: Parallelism::Fixed(NonZeroU32::new(queue).unwrap()),
            decode_memory_bytes: memory,
            ..Limits::DEFAULT.assets
        },
        image: ImageLimits {
            max_input_pixels: 1000,
            ..Limits::DEFAULT.image
        },
        ..Limits::DEFAULT
    };
    Arc::new(ComputePool::new(&limits, NonZeroUsize::MIN).unwrap())
}

#[test]
fn the_default_decode_memory_holds_one_decode_at_the_pixel_limit() {
    assert!(ComputePool::new(&Limits::DEFAULT, NonZeroUsize::MIN).is_ok());
}

#[test]
fn a_decode_memory_below_one_decode_is_refused_at_startup() {
    // One 1000² RGBA decode (4 MB plus the decoder tables) does not fit 4 MB.
    let limits = Limits {
        assets: AssetLimits {
            decode_memory_bytes: 4_000_000,
            ..Limits::DEFAULT.assets
        },
        image: ImageLimits {
            max_input_pixels: 1_000_000,
            ..Limits::DEFAULT.image
        },
        ..Limits::DEFAULT
    };
    let refused = ComputePool::new(&limits, NonZeroUsize::MIN).err();
    assert_eq!(
        refused,
        Some(DecodeMemoryBelowOneDecode {
            decode_memory_bytes: 4_000_000 / 1024 * 1024,
            one_decode_bytes: decode_budget(1_000_000),
        })
    );
}

/// Tracks a quantity held by running jobs and the most ever held at once.
#[derive(Default)]
struct HighWater {
    now: AtomicU64,
    most: AtomicU64,
}

impl HighWater {
    fn hold(&self, amount: u64) {
        let now = self.now.fetch_add(amount, Ordering::SeqCst) + amount;
        self.most.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(5));
        self.now.fetch_sub(amount, Ordering::SeqCst);
    }

    fn most(&self) -> u64 {
        self.most.load(Ordering::SeqCst)
    }
}

/// Fails the test when `work` takes longer than 5 s (a gate that never
/// opens hangs instead of failing).
async fn within_5s<T>(what: &str, work: impl Future<Output = T>) -> T {
    match tokio::time::timeout(Duration::from_secs(5), work).await {
        Ok(output) => output,
        Err(elapsed) => panic!("{what}: still waiting after {elapsed}"),
    }
}

/// Waits until `pool` has `jobs` admitted.
async fn until_admitted(pool: &ComputePool, jobs: usize) {
    let admitted = async {
        while pool.admitted() != jobs {
            tokio::task::yield_now().await;
        }
    };
    within_5s(&format!("{jobs} admitted"), admitted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pool_never_exceeds_permits() {
    let pool = pool(3, 64, 64 * MIB);
    let running = Arc::new(HighWater::default());
    // The first three jobs meet at a barrier inside their work: they finish
    // only if the pool runs all three at once.
    let together = Arc::new(Barrier::new(3));
    let jobs: Vec<_> = (0..40)
        .map(|job| {
            let (pool, running) = (Arc::clone(&pool), Arc::clone(&running));
            let together = (job < 3).then(|| Arc::clone(&together));
            tokio::spawn(async move {
                pool.run(0, move || {
                    running.hold(1);
                    if let Some(together) = together {
                        together.wait();
                    }
                })
                .await
            })
        })
        .collect();
    within_5s("40 jobs on 3 permits", async {
        for job in jobs {
            job.await.unwrap().unwrap();
        }
    })
    .await;
    assert!(
        running.most() <= 3,
        "{} jobs ran at once on 3 permits",
        running.most()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pool_never_exceeds_decode_memory() {
    let pool = pool(8, 64, 10 * MIB);
    let held = Arc::new(HighWater::default());
    let jobs: Vec<_> = (1..=30)
        .map(|job| {
            let (pool, held) = (Arc::clone(&pool), Arc::clone(&held));
            let weight = (job % 5 + 1) * MIB;
            tokio::spawn(async move { pool.run(weight, move || held.hold(weight)).await })
        })
        .collect();
    for job in jobs {
        job.await.unwrap().unwrap();
    }
    assert!(
        held.most() <= 10 * MIB,
        "{} bytes decoded at once on 10 MiB",
        held.most()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn metadata_decode_waits_for_its_weight() {
    let pool = pool(4, 4, 10 * MIB);
    let (release, blocked) = mpsc::channel::<()>();
    let big = {
        let pool = Arc::clone(&pool);
        tokio::spawn(async move { pool.run(8 * MIB, move || blocked.recv().unwrap()).await })
    };
    until_admitted(&pool, 1).await;
    let started = Arc::new(AtomicU64::new(0));
    let metadata = {
        let (pool, started) = (Arc::clone(&pool), Arc::clone(&started));
        tokio::spawn(async move {
            pool.run(4 * MIB, move || started.store(1, Ordering::SeqCst))
                .await
        })
    };
    // Admitted, so only the memory gate (8 + 4 > 10 MiB) can keep it from
    // starting; give a wrong gate every chance to let it through.
    until_admitted(&pool, 2).await;
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        started.load(Ordering::SeqCst),
        0,
        "4 MiB started beside 8 MiB in a 10 MiB budget"
    );
    release.send(()).unwrap();
    big.await.unwrap().unwrap();
    metadata.await.unwrap().unwrap();
    assert_eq!(started.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pool_sheds_beyond_queue_with_busy() {
    let pool = pool(1, 1, 64 * MIB);
    let (release, blocked) = mpsc::channel::<()>();
    let running = {
        let pool = Arc::clone(&pool);
        tokio::spawn(async move { pool.run(0, move || blocked.recv().unwrap()).await })
    };
    until_admitted(&pool, 1).await;
    let waiting = {
        let pool = Arc::clone(&pool);
        tokio::spawn(async move { pool.run(0, || ()).await })
    };
    until_admitted(&pool, 2).await;
    let shed = pool.run(0, || ()).await;
    assert!(matches!(shed, Err(AssetError::Busy)), "{shed:?}");
    assert_eq!(pool.shed(), 1);
    release.send(()).unwrap();
    running.await.unwrap().unwrap();
    waiting.await.unwrap().unwrap();
    pool.run(0, || ()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_request_releases_its_permit() {
    let pool = pool(1, 1, 64 * MIB);
    let (release, blocked) = mpsc::channel::<()>();
    let running = {
        let pool = Arc::clone(&pool);
        tokio::spawn(async move { pool.run(0, move || blocked.recv().unwrap()).await })
    };
    until_admitted(&pool, 1).await;
    let waiting = {
        let pool = Arc::clone(&pool);
        tokio::spawn(async move { pool.run(0, || ()).await })
    };
    until_admitted(&pool, 2).await;
    waiting.abort();
    until_admitted(&pool, 1).await;
    // The cancelled job's slot is free again: this one is admitted, not shed.
    let next = {
        let pool = Arc::clone(&pool);
        tokio::spawn(async move { pool.run(0, || 42).await })
    };
    until_admitted(&pool, 2).await;
    assert_eq!(pool.shed(), 0);
    // A caller cancelled while its work runs holds the permit until the work
    // returns, then gives it back.
    running.abort();
    tokio::task::yield_now().await;
    assert_eq!(pool.admitted(), 2, "gates freed while the work still ran");
    release.send(()).unwrap();
    assert_eq!(next.await.unwrap().unwrap(), 42);
    until_admitted(&pool, 0).await;
}

#[tokio::test]
async fn a_job_larger_than_the_memory_budget_is_refused() {
    let pool = pool(1, 1, 10 * MIB);
    let refused = pool.run(11 * MIB, || ()).await;
    assert!(
        matches!(
            refused,
            Err(AssetError::InvalidImage(ExecError::MemoryLimit { .. }))
        ),
        "{refused:?}"
    );
    assert_eq!(pool.admitted(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panicking_job_is_a_typed_error_and_returns_its_gates() {
    let pool = pool(1, 1, 10 * MIB);
    let panicked = pool
        .run(MIB, || std::panic::panic_any::<&str>("decoder bug"))
        .await;
    match panicked {
        Err(AssetError::Panicked { message }) => assert_eq!(message, "decoder bug"),
        other => panic!("expected Panicked, got {other:?}"),
    }
    assert_eq!(pool.admitted(), 0);
    // Its memory and CPU permit are back too: a job of the whole budget runs.
    pool.run(10 * MIB, || ()).await.unwrap();
}

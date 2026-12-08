//! Memory budget of the streaming import: bytes this process holds while
//! a 64 MiB import runs, counted by a global allocator (a test binary of
//! its own, `[[test]] import_budget`, so no other test shares the
//! counter). The source samples the live heap each time the import pulls
//! a document; an import that kept documents, trees or payloads across
//! batches would grow with the input.
//!
//! Print the measurement: `cargo nextest run -p liberty-store --test
//! import_budget --no-capture`.

#[expect(
    dead_code,
    reason = "the `it` binary's setup, of which this binary uses a part"
)]
mod fixture;

use std::alloc::System;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};

use liberty_core::{AclMode, Sha256Hex};
use liberty_store::{
    ChunkReport, DocumentBody, ImportMode, ResumableSource, SourceOffset, SourcePosition,
};
use sha2::{Digest as _, Sha256};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};

use crate::fixture::{dataset, store};

#[global_allocator]
static COUNTER: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Documents of about 8 KiB: 8,192 of them make 64 MiB of input.
const DOCS: usize = 8_192;
const FILLER: usize = 8 * 1024;
/// The budget: the import's working set (one 1 MiB batch as text, trees
/// and two `COPY` payloads, plus driver buffers), whatever the input size.
const BUDGET: usize = 12 << 20;

/// The highest [`live`] seen by the source.
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// Bytes allocated and not yet freed, process-wide. `stats_alloc` already
/// adds a `realloc`'s growth to `bytes_allocated` (and its shrinkage to
/// `bytes_deallocated`); `bytes_reallocated` is the same delta again.
fn live() -> usize {
    let stats = COUNTER.stats();
    stats
        .bytes_allocated
        .checked_sub(stats.bytes_deallocated)
        .unwrap_or_else(|| panic!("more bytes freed than allocated: {stats:?}"))
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn import_holds_a_bounded_working_set(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    let filler = "x".repeat(FILLER);
    let baseline = live();
    // Generated lazily: the input never exists in memory as a whole.
    let docs = (0..DOCS).map(move |i| {
        PEAK.fetch_max(live(), Ordering::Relaxed);
        let text = format!(r#"{{"_id":"doc-{i}","_type":"t","n":{i},"text":"{filler}"}}"#);
        Ok::<_, Infallible>(DocumentBody::from_json(text).unwrap())
    });
    let report = store.import(&handle, docs, "seed").await.unwrap();
    assert_eq!(report.documents, DOCS);
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(baseline);
    let input = DOCS * FILLER;
    println!(
        "import of {} MiB: peak live heap {} KiB above baseline",
        input >> 20,
        peak >> 10
    );
    assert!(
        peak < BUDGET,
        "the import held {peak} bytes at once (budget {BUDGET}, input {input})"
    );
}

/// A lazy document stream implementing [`ResumableSource`] so `import_next_chunk`
/// never materialises a whole chunk in memory.
struct SyntheticStream {
    next: usize,
    total: usize,
    filler: String,
    offset: u64,
    sha: Sha256,
    peak: &'static AtomicUsize,
}

impl SyntheticStream {
    fn new(total: usize, filler: String, peak: &'static AtomicUsize) -> Self {
        Self {
            next: 0,
            total,
            filler,
            offset: 0,
            sha: Sha256::new(),
            peak,
        }
    }
}

impl Iterator for SyntheticStream {
    type Item = Result<DocumentBody, Infallible>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.total {
            return None;
        }
        self.peak.fetch_max(live(), Ordering::Relaxed);
        let i = self.next;
        self.next += 1;
        let text = format!(
            r#"{{"_id":"chunk-doc-{i}","_type":"t","n":{i},"text":"{}"}}"#,
            self.filler
        );
        self.offset += text.len() as u64;
        self.sha.update(text.as_bytes());
        Some(Ok(DocumentBody::from_json(text).unwrap()))
    }
}

impl ResumableSource for SyntheticStream {
    fn offset(&self) -> SourceOffset {
        SourceOffset::new(self.offset)
    }

    fn position(&self) -> SourcePosition {
        SourcePosition {
            offset: SourceOffset::new(self.offset),
            prefix_sha256: Sha256Hex::from_bytes(self.sha.clone().finalize().into()),
        }
    }
}

static CHUNK_PEAK: AtomicUsize = AtomicUsize::new(0);

/// 4 chunks of 4 MiB each (16 MiB total) hold the same bounded working set as
/// 1 chunk (`O(BATCH_BYTES + largest document)`), never growing with the chunk
/// count.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn chunk_memory_is_bounded(pool: PgPoolOptions, connect: PgConnectOptions) {
    const CHUNK_BUDGET: u64 = 4 << 20;
    const DOCS_PER_CHUNK: usize = 512; // 512 * 8 KiB = 4 MiB

    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let filler = "y".repeat(FILLER);

    // Measure 1 chunk first (warmed pool).
    let mut job_one = store
        .import_job(&ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap()
        .with_chunk_bytes(CHUNK_BUDGET);
    let baseline_one = live();
    CHUNK_PEAK.store(baseline_one, Ordering::Relaxed);
    let mut src_one = SyntheticStream::new(DOCS_PER_CHUNK, filler.clone(), &CHUNK_PEAK);
    let mut chunks_one = 0usize;
    loop {
        let (rest, report) = store
            .import_next_chunk(&mut job_one, src_one, "seed")
            .await
            .unwrap();
        src_one = rest;
        match report {
            ChunkReport::Committed(_) => chunks_one += 1,
            ChunkReport::AlreadyCommitted { .. } => {}
            ChunkReport::Exhausted => break,
        }
    }
    let peak_one = CHUNK_PEAK
        .load(Ordering::Relaxed)
        .saturating_sub(baseline_one);

    // Measure 4 chunks (4× the input).
    let mut job_four = store
        .import_job(&ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap()
        .with_chunk_bytes(CHUNK_BUDGET);
    let baseline_four = live();
    CHUNK_PEAK.store(baseline_four, Ordering::Relaxed);
    let mut src_four = SyntheticStream::new(DOCS_PER_CHUNK * 4, filler, &CHUNK_PEAK);
    let mut chunks_four = 0usize;
    loop {
        let (rest, report) = store
            .import_next_chunk(&mut job_four, src_four, "seed")
            .await
            .unwrap();
        src_four = rest;
        match report {
            ChunkReport::Committed(_) => chunks_four += 1,
            ChunkReport::AlreadyCommitted { .. } => {}
            ChunkReport::Exhausted => break,
        }
    }
    let peak_four = CHUNK_PEAK
        .load(Ordering::Relaxed)
        .saturating_sub(baseline_four);
    println!(
        "chunked import: 1 chunk ({chunks_one} tx) peak {} KiB, 4 chunks ({chunks_four} tx) peak {} KiB",
        peak_one >> 10,
        peak_four >> 10
    );
    assert!(
        chunks_four >= 4,
        "expected at least 4 chunks, got {chunks_four}"
    );
    assert!(
        peak_one < BUDGET,
        "1-chunk peak {peak_one} exceeded budget {BUDGET}"
    );
    assert!(
        peak_four < BUDGET,
        "4-chunk peak {peak_four} exceeded budget {BUDGET}"
    );
    // 4 chunks must peak like 1 chunk (not 4×): within 2× + 2 MiB headroom for
    // allocator/driver noise.
    assert!(
        peak_four <= peak_one.saturating_mul(2) + (2 << 20),
        "4-chunk peak ({peak_four}) grew far past 1-chunk peak ({peak_one})"
    );
}

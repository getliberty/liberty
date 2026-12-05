//! `create_patch` and `apply_patch` on realistic Sanity documents.
//!
//! `create_patch` is measured twice: against `right_parsed` (no shared
//! storage, as the Go benchmark diffs) and against `right`, the edited
//! version sharing untouched subtrees (the store's case: the shortcut).
//!
//! The same workloads are measured with the Go reference and mendoza-js by
//! the harness in `tests/fixtures/crosscheck/` (see its `README.md`). With
//! `WORKLOADS_OUT=<dir>` set, this binary writes each workload there as
//! `<name>.json` (left, right, our patch) for that harness, then benches.
//! With `BATCH_TIMING=1` it instead times `apply_patch` exactly as
//! `bench.mjs` times mendoza-js (200 warm-up calls, then batches of 50 for
//! two seconds; the median per call), for like-for-like ratios.
//!
//! mimalloc is the global allocator, as a server build would use (and as
//! the JS engine's allocator is tuned for small objects).

use std::hint::black_box;
use std::io::Write as _;
use std::time::{Duration, Instant};

use criterion::Criterion;
use liberty_mendoza::{Patch, apply_patch, create_patch};

mod workloads;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Writes the workloads for the Go and mendoza-js benchmarks.
fn export(dir: &str) -> std::io::Result<()> {
    for workload in workloads::all() {
        let patch = create_patch(&workload.left, &workload.right).map_err(std::io::Error::other)?;
        let file = format!(
            r#"{{"left":{},"right":{},"patch":{}}}"#,
            workload.left.to_json_string(),
            workload.right.to_json_string(),
            patch.to_value().to_json_string()
        );
        std::fs::write(format!("{dir}/{}.json", workload.name), file)?;
    }
    Ok(())
}

/// The median time of one `apply_patch` call, timed as `bench.mjs` does.
fn batch_median(left: &liberty_value::Value, patch: &Patch) -> std::io::Result<Duration> {
    for _ in 0..200 {
        black_box(apply_patch(black_box(left), black_box(patch))).map_err(std::io::Error::other)?;
    }
    let mut samples = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let start = Instant::now();
        for _ in 0..50 {
            black_box(apply_patch(black_box(left), black_box(patch)))
                .map_err(std::io::Error::other)?;
        }
        samples.push(start.elapsed() / 50);
    }
    samples.sort_unstable();
    samples
        .get(samples.len() / 2)
        .copied()
        .ok_or_else(|| std::io::Error::other("no samples in two seconds"))
}

fn batch_timing() -> std::io::Result<()> {
    for workload in workloads::all() {
        let patch = create_patch(&workload.left, &workload.right).map_err(std::io::Error::other)?;
        let median = batch_median(&workload.left, &patch)?;
        writeln!(
            std::io::stdout(),
            "apply_patch/{}: {:.2} µs",
            workload.name,
            median.as_secs_f64() * 1e6
        )?;
    }
    Ok(())
}

fn bench(c: &mut Criterion) -> std::io::Result<()> {
    for workload in workloads::all() {
        let (left, right) = (&workload.left, &workload.right);
        let patch = create_patch(left, right).map_err(std::io::Error::other)?;
        c.bench_function(&format!("create_patch/{}", workload.name), |b| {
            b.iter(|| create_patch(black_box(left), black_box(&workload.right_parsed)));
        });
        c.bench_function(&format!("create_patch_shared/{}", workload.name), |b| {
            b.iter(|| create_patch(black_box(left), black_box(right)));
        });
        c.bench_function(&format!("apply_patch/{}", workload.name), |b| {
            b.iter(|| apply_patch(black_box(left), black_box(&patch)));
        });
    }
    Ok(())
}

fn main() -> std::io::Result<()> {
    if let Ok(dir) = std::env::var("WORKLOADS_OUT") {
        export(&dir)?;
    }
    if std::env::var_os("BATCH_TIMING").is_some() {
        return batch_timing();
    }
    // What `criterion_group!` expands to, with the setup error propagated.
    let mut criterion = Criterion::default().configure_from_args();
    bench(&mut criterion)?;
    criterion.final_summary();
    Ok(())
}

//! `Telemetry::tenant` under contention: the tenant table is read on every
//! request. One iteration is one lookup on each of 8 threads at once, so
//! the time per iteration is what 8 concurrent requests pay. Run:
//! `cargo bench -p liberty-api --bench tenant`.

use std::hint::black_box;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_api::telemetry::{Attribute, Completion, Recorder, Telemetry};
use liberty_core::telemetry::{Counter, Histogram};
use liberty_core::{DatasetName, Limits, ProjectId};

const THREADS: usize = 8;

/// Drops every recording, so the bench times the table alone.
#[derive(Debug)]
struct Nothing;

impl Recorder for Nothing {
    fn add(&self, _: Counter, _: u64, _: &[Attribute]) {}

    fn record(&self, _: Histogram, _: f64, _: &[Attribute]) {}
}

type Request = (ProjectId, DatasetName, Completion);

fn request(project: usize, dataset: &str, completion: Completion) -> Request {
    let project = format!("p{project}")
        .parse()
        .unwrap_or_else(|e| panic!("{e}"));
    let dataset = dataset.parse().unwrap_or_else(|e| panic!("{e}"));
    (project, dataset, completion)
}

/// A full table (`max_tenants` pairs admitted).
fn full_table() -> Telemetry {
    let limits = Limits::DEFAULT.telemetry;
    let telemetry = Telemetry::new(Arc::new(Nothing), limits);
    for n in 0..limits.max_tenants {
        let (project, dataset, _) = request(n, "production", Completion::Success);
        telemetry.tenant(&project, Some(&dataset), Completion::Success);
    }
    telemetry
}

/// Each thread cycles through `requests[thread..]`, `iters` lookups each.
fn contended(telemetry: &Telemetry, requests: &[Request], iters: u64) -> Duration {
    let start = Barrier::new(THREADS + 1);
    thread::scope(|scope| {
        for offset in 0..THREADS {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                let mut cycle = requests.iter().cycle().skip(offset);
                for _ in 0..iters {
                    let Some((project, dataset, completion)) = cycle.next() else {
                        return;
                    };
                    black_box(telemetry.tenant(project, Some(dataset), *completion));
                }
            });
        }
        start.wait();
        let began = Instant::now();
        // The scope joins every thread before it returns.
        began
    })
    .elapsed()
}

fn tenant(c: &mut Criterion) {
    let telemetry = full_table();
    let hot = [request(7, "production", Completion::Success)];
    // 80 % admitted pairs, 10 % failures on unknown pairs, 10 % successes
    // past the cap.
    let mixed: Vec<Request> = (0..100)
        .map(|n| match n % 10 {
            8 => request(n, "guess", Completion::Failure),
            9 => request(5000 + n, "production", Completion::Success),
            _ => request(n * 10, "production", Completion::Success),
        })
        .collect();
    let mut group = c.benchmark_group(format!("tenant/{THREADS}-threads"));
    for (name, requests) in [("hot", &hot[..]), ("mixed", &mixed[..])] {
        group.bench_function(name, |b| {
            b.iter_custom(|iters| contended(&telemetry, requests, iters));
        });
    }
    group.finish();
}

criterion_group!(benches, tenant);
criterion_main!(benches);

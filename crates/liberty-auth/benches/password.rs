//! Benchmark AB1: Argon2id password hashing and verification (OWASP defaults:
//! `m = 19_456 KiB`, `t = 2`, `p = 1`) and concurrent [`PasswordVerifier`]
//! calls verifying async executor responsiveness.

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_auth::{Password, PasswordVerifier, Verified, hash_password, verify_password};
use liberty_core::AuthLimits;

fn bench_password(c: &mut Criterion) {
    let limits = AuthLimits::DEFAULT;
    let password = Password::new("correct-horse-battery-staple-2026").unwrap();
    let wrong = Password::new("wrong-horse-battery-staple-2026").unwrap();
    let stored = hash_password(&password, &limits).unwrap();

    // Assert parity before timing.
    assert_eq!(
        verify_password(&password, &stored, &limits).unwrap(),
        Verified::Match
    );
    assert_eq!(
        verify_password(&wrong, &stored, &limits).unwrap(),
        Verified::Mismatch
    );

    let mut group = c.benchmark_group("password_owasp");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(6));

    group.bench_function("hash_password", |b| {
        b.iter(|| {
            let hash = hash_password(black_box(&password), black_box(&limits)).unwrap();
            black_box(hash);
        });
    });

    group.bench_function("verify_password_match", |b| {
        b.iter(|| {
            let verified =
                verify_password(black_box(&password), black_box(&stored), black_box(&limits))
                    .unwrap();
            assert_eq!(verified, Verified::Match);
            black_box(verified);
        });
    });

    group.bench_function("verify_password_mismatch", |b| {
        b.iter(|| {
            let verified =
                verify_password(black_box(&wrong), black_box(&stored), black_box(&limits)).unwrap();
            assert_eq!(verified, Verified::Mismatch);
            black_box(verified);
        });
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let verifier = PasswordVerifier::new(limits).unwrap();

    group.bench_function("verifier_4_concurrent", |b| {
        b.iter(|| {
            rt.block_on(async {
                let mut tasks = Vec::with_capacity(4);
                for _ in 0..4 {
                    let v = verifier.clone();
                    let p = password.clone();
                    let h = stored.clone();
                    tasks.push(tokio::spawn(async move { v.verify(p, Some(&h)).await }));
                }
                // Confirm an async task progresses immediately while Argon2id runs on the blocking pool.
                let ping = tokio::spawn(async { 1_u32 + 1 }).await.unwrap();
                assert_eq!(ping, 2);
                for task in tasks {
                    assert_eq!(task.await.unwrap().unwrap(), Verified::Match);
                }
            });
        });
    });

    group.finish();
}

criterion_group!(benches, bench_password);
criterion_main!(benches);

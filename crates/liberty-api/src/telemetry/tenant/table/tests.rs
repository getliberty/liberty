//! The table's locking: lookups and overflow never wait for an admission,
//! and concurrent admissions respect the cap exactly.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use liberty_core::{DatasetName, ProjectId};

use super::{Completion, TenantAttribution, TenantTable};

fn project(n: usize) -> ProjectId {
    format!("p{n}").parse().unwrap()
}

fn production() -> DatasetName {
    "production".parse().unwrap()
}

/// Runs `lookup` on another thread while this one holds the admission
/// mutex: it returns only if it never asks for that mutex.
fn without_the_mutex(
    table: &TenantTable,
    lookup: impl FnOnce(&TenantTable) -> TenantAttribution + Send,
) -> TenantAttribution {
    let held = table.names.lock().unwrap();
    let (sent, received) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| sent.send(lookup(table)).unwrap());
        let answer = received.recv_timeout(Duration::from_secs(5));
        drop(held);
        answer.expect("the lookup waited for the admission mutex")
    })
}

#[test]
fn overflow_and_known_pairs_take_no_lock() {
    let table = TenantTable::new(2);
    for n in 0..2 {
        table.attribute(&project(n), Some(&production()), Completion::Success);
    }
    let overflow = without_the_mutex(&table, |t| {
        t.attribute(&project(9), Some(&production()), Completion::Success)
    });
    assert_eq!(overflow, TenantAttribution::Overflow);
    let known = without_the_mutex(&table, |t| {
        t.attribute(&project(1), Some(&production()), Completion::Failure)
    });
    assert_eq!(
        known,
        TenantAttribution::Admitted {
            project: "p1",
            dataset: Some("production")
        }
    );
    let unknown = without_the_mutex(&table, |t| {
        t.attribute(&project(7), None, Completion::Failure)
    });
    assert_eq!(unknown, TenantAttribution::Unresolved);
}

#[test]
fn concurrent_admissions_fill_the_cap_exactly() {
    let table = TenantTable::new(64);
    let attributions: Vec<Vec<TenantAttribution>> = thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|worker| {
                let table = &table;
                scope.spawn(move || {
                    // Every worker races for the same 128 pairs.
                    (0..128)
                        .map(|n| {
                            let n = (n + worker * 16) % 128;
                            table.attribute(&project(n), Some(&production()), Completion::Success)
                        })
                        .collect()
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let held: Vec<TenantAttribution> = (0..128)
        .map(|n| table.attribute(&project(n), Some(&production()), Completion::Failure))
        .collect();
    let admitted = held
        .iter()
        .filter(|held| **held != TenantAttribution::Unresolved)
        .count();
    assert_eq!(admitted, 64);
    // Every worker got the table's answer: the pair if it is admitted,
    // else the overflow bucket.
    for (worker, answers) in attributions.iter().enumerate() {
        for (step, answer) in answers.iter().enumerate() {
            let n = (step + worker * 16) % 128;
            let expected = match held[n] {
                TenantAttribution::Unresolved => TenantAttribution::Overflow,
                admitted => admitted,
            };
            assert_eq!(*answer, expected, "worker {worker}, pair {n}");
        }
    }
}

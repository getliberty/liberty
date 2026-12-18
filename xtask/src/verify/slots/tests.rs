use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};

use super::{SlotDir, SlotPolicy, acquire};
use crate::lock::Holder;

fn holder(checkout: &str) -> Holder {
    Holder::this(Utf8Path::new(checkout)).unwrap()
}

fn policy(capacity: usize) -> SlotPolicy {
    SlotPolicy {
        capacity: NonZeroUsize::new(capacity).unwrap(),
        poll: Duration::from_millis(5),
    }
}

fn dir(capacity: usize) -> (tempfile::TempDir, SlotDir) {
    let tmp = tempfile::tempdir().unwrap();
    let path = Utf8PathBuf::from_path_buf(tmp.path().join("liberty-slots")).unwrap();
    (tmp, SlotDir::new(&path, &policy(capacity)).unwrap())
}

#[test]
fn a_slot_left_by_a_dead_holder_is_taken_over() {
    let (_tmp, slots) = dir(1);
    // A crashed verify leaves its slot files behind, naming itself, but the
    // kernel released its lock when the process died.
    std::fs::write(slots.slot(0).path(), "").unwrap();
    let mut gone = holder("/gone/checkout");
    gone.pid = 999_999;
    std::fs::write(
        format!("{}.holder.toml", slots.slot(0).path()),
        toml::to_string(&gone).unwrap(),
    )
    .unwrap();
    let mut waited = false;
    let slot = acquire(&slots, &policy(1), &holder("/me"), |_| {
        waited = true;
        Ok(())
    })
    .unwrap();
    assert!(!waited, "a stale slot must not make anyone wait");
    let named = slots.slot(0).named_holder().unwrap().unwrap();
    assert_eq!(named.checkout, "/me");
    drop(slot);
}

#[test]
fn a_waiter_names_the_holders_and_gets_the_slot_once_it_is_released() {
    let (_tmp, slots) = dir(1);
    let first = acquire(&slots, &policy(1), &holder("/first"), |_| Ok(())).unwrap();
    let slots = Arc::new(slots);
    let waiter = {
        let slots = Arc::clone(&slots);
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            let slot = acquire(&slots, &policy(1), &holder("/second"), |waiting| {
                seen = waiting.holders.to_vec();
                Ok(())
            })
            .unwrap();
            drop(slot);
            seen
        })
    };
    std::thread::sleep(Duration::from_millis(50));
    drop(first);
    let seen = waiter.join().unwrap();
    let first = seen[0].as_ref().expect("named");
    assert_eq!(first.checkout, "/first");
}

#[test]
fn many_verifies_never_exceed_capacity_and_all_finish() {
    let (_tmp, slots) = dir(2);
    let slots = Arc::new(slots);
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let workers: Vec<_> = (0..8)
        .map(|n| {
            let (slots, running, peak) =
                (Arc::clone(&slots), Arc::clone(&running), Arc::clone(&peak));
            std::thread::spawn(move || {
                let slot =
                    acquire(&slots, &policy(2), &holder(&format!("/w{n}")), |_| Ok(())).unwrap();
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(10));
                running.fetch_sub(1, Ordering::SeqCst);
                drop(slot);
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert!(peak.load(Ordering::SeqCst) <= 2, "{peak:?}");
}

#[test]
fn runs_with_different_capacities_use_different_slot_files() {
    let tmp = tempfile::tempdir().unwrap();
    let base = Utf8PathBuf::from_path_buf(tmp.path().to_owned()).unwrap();
    let one = SlotDir::new(&base, &policy(1)).unwrap();
    let two = SlotDir::new(&base, &policy(2)).unwrap();
    assert_ne!(one.slot(0).path(), two.slot(0).path());
}

#[test]
fn the_capacity_comes_from_the_policy_or_the_environment_variable() {
    assert_eq!(SlotPolicy::parse(None).unwrap(), SlotPolicy::DEFAULT);
    assert_eq!(SlotPolicy::parse(Some("3")).unwrap().capacity.get(), 3);
    assert!(SlotPolicy::parse(Some("0")).is_err());
}

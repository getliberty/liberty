//! Store slots: memory pressure, cancellation, and fairness between
//! client addresses (audit row `api/store-slot-queue-fairness`).

use std::net::IpAddr;

use futures_util::poll;
use liberty_core::Limits;

use super::*;
use crate::admission::AdmissionGates;
use crate::admission::budget::RequestAdmission;
use crate::admission::peer::Peer;
use crate::admission::pool_partition::PoolPartition;
use crate::admission::result_memory::ResultMemory;

fn request() -> (OwnedSemaphorePermit, RequestBudget) {
    let partition = PoolPartition::of(3, 0);
    let admission = RequestAdmission::new(
        &Limits::DEFAULT.http,
        AdmissionGates::new(4, 1, partition, 1, usize::MAX),
        ResultMemory::new(partition.queries(), 1024),
    );
    let peer = Peer::of(IpAddr::from([192, 0, 2, 1]));
    admission.admit(Some(peer), 0).unwrap()
}

#[tokio::test]
async fn result_pressure_blocks_reads_without_taking_store_slots() {
    let (_request, budget) = request();
    let memory = &budget.result_memory;
    let other = RequestBudget {
        peer: None,
        ..budget.clone()
    };
    let pressure = memory.reserve(&other).await.unwrap();
    let mut read = Box::pin(CatalogReply::stored(&budget));
    assert!(poll!(&mut read).is_pending());
    assert_eq!(budget.store_slots.in_use(), 0);
    assert_eq!(memory.peers(), 1);
    drop(read);
    assert_eq!(memory.peers(), 0);
    drop(pressure);
    assert_eq!(memory.available(), memory.share() as usize);
    assert_eq!(memory.peers(), 0);
}

#[tokio::test]
async fn cancelling_a_queued_store_read_returns_the_whole_share() {
    let (_request, budget) = request();
    let mut slots = Vec::new();
    for _ in 0..budget.store_slots.capacity() {
        slots.push(StoreSlot::take(&budget).await.unwrap());
    }
    let memory = &budget.result_memory;
    let mut read = Box::pin(CatalogReply::stored(&budget));
    assert!(poll!(&mut read).is_pending());
    assert_eq!((memory.available(), memory.peers()), (0, 1));
    drop(read);
    assert_eq!(memory.available(), memory.share() as usize);
    assert_eq!(memory.peers(), 0);
    drop(slots);

    let read = CatalogReply::stored(&budget).await.unwrap();
    assert_eq!(budget.store_slots.in_use(), 1);
    let held = read.json(["a"], || panic!("small reply")).unwrap();
    assert_eq!(budget.store_slots.in_use(), 0);
    assert_eq!(held.as_str(), r#"["a"]"#);
    assert_eq!(
        memory.available(),
        memory.share() as usize - held.as_str().len()
    );
    assert_eq!(memory.peers(), 1);
    drop(held);
    assert_eq!(memory.available(), memory.share() as usize);
    assert_eq!(memory.peers(), 0);
}

/// Two store slots; each address may hold or wait for `per_peer` of them.
fn admission(per_peer: usize) -> std::sync::Arc<RequestAdmission> {
    let partition = PoolPartition::of(3, 0);
    assert_eq!(partition.reserve().get(), 2);
    std::sync::Arc::new(RequestAdmission::new(
        &Limits::DEFAULT.http,
        AdmissionGates::new(10_000, 1, partition, 1, per_peer),
        ResultMemory::new(partition.queries(), 1024),
    ))
}

/// A request from `last` (192.0.2.`last`) that takes a store slot, holds it
/// for `hold`, and reports when it got it, or that it was shed.
fn store_read(
    admission: &std::sync::Arc<RequestAdmission>,
    last: u8,
    hold: std::time::Duration,
) -> tokio::task::JoinHandle<Result<tokio::time::Instant, ApiError>> {
    let admission = std::sync::Arc::clone(admission);
    tokio::spawn(async move {
        let peer = Peer::of(IpAddr::from([192, 0, 2, last]));
        let (_request, budget) = admission.admit(Some(peer), 0).unwrap();
        let slot = StoreSlot::take(&budget).await?;
        let got = tokio::time::Instant::now();
        tokio::time::sleep(hold).await;
        drop(slot);
        Ok(got)
    })
}

/// How long a second client's one read waits behind a first client's
/// burst of `burst` reads (each holding a slot for 10 ms), and how many of
/// the burst were shed.
async fn wait_behind_a_burst(per_peer: usize, burst: usize) -> (std::time::Duration, usize) {
    let admission = admission(per_peer);
    let hold = std::time::Duration::from_millis(10);
    let start = tokio::time::Instant::now();
    let reads: Vec<_> = (0..burst)
        .map(|_| store_read(&admission, 1, hold))
        .collect();
    // Let the burst queue before the other client arrives.
    tokio::task::yield_now().await;
    tokio::time::sleep(std::time::Duration::from_micros(1)).await;
    let other = store_read(&admission, 2, hold).await.unwrap().unwrap();
    let mut shed = 0;
    for read in reads {
        match read.await.unwrap() {
            Ok(_) => {}
            Err(ApiError::Overloaded(Some(GateKind::DbPool))) => shed += 1,
            Err(other) => panic!("{other:?}"),
        }
    }
    (other - start, shed)
}

/// Audit row `api/store-slot-queue-fairness` (review M3): unbounded, a
/// burst of 200 reads from one address queues ahead of another client's
/// read for 100 slot turns (1 s on 2 slots at 10 ms each); bounded at 8
/// per address, the rest of the burst is shed at once with the 503 of a
/// full pool and the other client waits at most 4 turns (40 ms).
#[tokio::test(start_paused = true)]
async fn one_address_burst_cannot_starve_another() {
    let (unbounded, shed) = wait_behind_a_burst(usize::MAX, 200).await;
    assert_eq!(shed, 0);
    assert!(
        unbounded >= std::time::Duration::from_secs(1),
        "{unbounded:?}"
    );
    let (bounded, shed) = wait_behind_a_burst(8, 200).await;
    assert_eq!(shed, 200 - 8);
    assert!(
        bounded <= std::time::Duration::from_millis(40),
        "{bounded:?}"
    );
}

/// Within one address the reads that are kept get their slots first in,
/// first out.
#[tokio::test(start_paused = true)]
async fn an_address_keeps_its_order() {
    let admission = admission(8);
    let hold = std::time::Duration::from_millis(10);
    let reads: Vec<_> = (0..8).map(|_| store_read(&admission, 1, hold)).collect();
    let mut got = Vec::new();
    for read in reads {
        got.push(read.await.unwrap().unwrap());
    }
    assert!(got.is_sorted(), "{got:?}");
    assert!(
        got.windows(3).all(|w| w[0] < w[2]),
        "two at a time: {got:?}"
    );
}

/// A request without an address (in-process router tests) is not bounded
/// per address; one whose address was shed is answered with the pool's
/// 503 and leaves nothing held.
#[tokio::test]
async fn the_shed_holds_nothing() {
    let admission = admission(1);
    let peer = Peer::of(IpAddr::from([192, 0, 2, 9]));
    let (_first, budget) = admission.admit(Some(peer), 0).unwrap();
    let held = StoreSlot::take(&budget).await.unwrap();
    let (_second, again) = admission.admit(Some(peer), 0).unwrap();
    let shed = StoreSlot::take(&again).await.unwrap_err();
    assert_eq!(shed, ApiError::Overloaded(Some(GateKind::DbPool)));
    assert_eq!(budget.store_slots.in_use(), 1);
    let (_third, anonymous) = admission.admit(None, 0).unwrap();
    let other = StoreSlot::take(&anonymous).await.unwrap();
    drop((held, other));
    assert_eq!(budget.store_slots.in_use(), 0);
    StoreSlot::take(&again).await.unwrap();
}

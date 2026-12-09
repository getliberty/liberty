//! Bounded queues: a subscriber that does not read is cut off after whole
//! transactions, never buffered without bound, and never delays another.
//! Human review: concurrency.

use futures_util::{FutureExt, StreamExt};
use liberty_core::ListenLimits;
use liberty_listen::{CutOff, End};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, ending, events};

/// Transactions `from..to`, each creating two documents.
async fn commits(lake: &Lake, from: usize, to: usize) {
    for i in from..to {
        let create = format!(
            r#"[{{"create":{{"_id":"a{i}","_type":"t"}}}},{{"create":{{"_id":"b{i}","_type":"t"}}}}]"#
        );
        lake.commit(&format!("t{i}"), &create).await;
    }
}

#[sqlx::test]
async fn slow_subscriber_is_cut_off_and_never_delays_another(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let limits = ListenLimits {
        listener_queue_transactions: 2,
        ..ListenLimits::DEFAULT
    };
    let lake = Lake::with_limits(pool, &connect, limits).await;
    let mut stuck = lake.listen(Listener::new("*")).await;
    let mut reader = lake.listen(Listener::new("*")).await;
    // The reader keeps up with each transaction while the stuck one never
    // polls: the reader gets every event.
    for i in 0..5 {
        commits(&lake, i, i + 1).await;
        assert_eq!(events(&mut reader, 2).await.len(), 2);
    }
    // The stuck one gets the whole transactions it had queued, then the cut.
    let queued = events(&mut stuck, 4).await;
    assert!(queued.iter().all(|e| e["transactionTotalEvents"] == 2));
    assert!(matches!(
        ending(&mut stuck).await,
        Some(End::Lagged(CutOff::QueueFull))
    ));
    // No extra delivery, second reason or wait for another wakeup.
    assert!(matches!(stuck.next().now_or_never(), Some(None)));
}

#[sqlx::test]
async fn subscriber_over_its_bytes_is_cut_off(pool: PgPoolOptions, connect: PgConnectOptions) {
    let limits = ListenLimits {
        listener_queue_bytes: 1_000,
        ..ListenLimits::DEFAULT
    };
    let lake = Lake::with_limits(pool, &connect, limits).await;
    let mut stuck = lake.listen(Listener::new("*")).await;
    commits(&lake, 0, 4).await;
    assert!(matches!(
        ending(&mut stuck).await,
        Some(End::Lagged(CutOff::Bytes))
    ));
}

/// A reader that keeps up never runs out of bytes: each delivery's share
/// returns once its events are read, so ten times the budget passes.
#[sqlx::test]
async fn byte_shares_return_as_the_reader_reads(pool: PgPoolOptions, connect: PgConnectOptions) {
    let limits = ListenLimits {
        listener_queue_bytes: 1_000,
        ..ListenLimits::DEFAULT
    };
    let lake = Lake::with_limits(pool, &connect, limits).await;
    let mut reader = lake.listen(Listener::new("*")).await;
    for i in 0..20 {
        commits(&lake, i, i + 1).await;
        assert_eq!(events(&mut reader, 2).await.len(), 2, "transaction {i}");
    }
}

/// The node's bytes bound every subscriber together: two stuck ones, each
/// within its own budget, exceed the node's and the later one is cut off.
#[sqlx::test]
async fn node_bytes_bound_all_subscribers(pool: PgPoolOptions, connect: PgConnectOptions) {
    let limits = ListenLimits {
        listener_queue_bytes: 100_000,
        listen_buffer_total_bytes: 1_500,
        ..ListenLimits::DEFAULT
    };
    let lake = Lake::with_limits(pool, &connect, limits).await;
    let mut first = lake.listen(Listener::new("*")).await;
    let mut second = lake.listen(Listener::new("*")).await;
    commits(&lake, 0, 4).await;
    let ends = [ending(&mut first).await, ending(&mut second).await];
    assert!(
        ends.iter()
            .any(|end| matches!(end, Some(End::Lagged(CutOff::NodeBytes)))),
        "{ends:?}"
    );
}

//! The tailer against real Postgres: woken by `NOTIFY` (the poll set out
//! of reach), surviving a lost `LISTEN` session, halting on a log gap, and
//! two nodes delivering identical streams. Human review: concurrency.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use liberty_core::ListenLimits;
use liberty_listen::{End, HaltReason, Hub, Subscription};
use liberty_store::{PoolObserver, StatementEvent, Store};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, OPTIONS, commit, ending, events, sequenced};

/// A poll no test waits for: only a wake-up delivers in time.
fn notify_only() -> ListenLimits {
    ListenLimits {
        tailer_poll: Duration::from_secs(3_600),
        ..ListenLimits::DEFAULT
    }
}

#[sqlx::test]
async fn tailer_wakes_on_notify(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::with_limits(pool, &connect, notify_only()).await;
    let mut sub = lake.listen(Listener::new("*")).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    lake.commit("t2", r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await;
    assert_eq!(events(&mut sub, 2).await.len(), 2);
}

#[sqlx::test]
async fn tailer_rereads_everything_after_the_listen_connection_drops(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::with_limits(pool, &connect, notify_only()).await;
    let mut sub = lake.listen(Listener::new("*")).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    events(&mut sub, 1).await;
    let killed: i64 = sqlx::query_scalar(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
          WHERE query ILIKE 'LISTEN%' AND datname = current_database()",
    )
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(killed, 1, "one LISTEN session per node");
    lake.commit("t2", r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await;
    let [event] = <[_; 1]>::try_from(events(&mut sub, 1).await).unwrap();
    assert_eq!(event["id"], "t2#b");
}

/// A forged position past the head: the tailer reads it twice, then
/// halts its listeners with a typed reason instead of skipping.
#[sqlx::test]
async fn seq_gap_halts_the_listeners_with_log_gap(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let mut sub = lake.listen(Listener::new("*")).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    events(&mut sub, 1).await;
    // Index and log rows first, as the write path writes them: stamping a
    // transaction without them is OL900 (migration 0070).
    sqlx::query(
        "INSERT INTO txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT dataset_id, 't1-forged', committed_at, hint_lsn, doc_ids, prev_revs
           FROM txn_index WHERE dataset_id = $1 AND txn_id = 't1'",
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         SELECT dataset_id, 't1-forged', committed_at, author, mutations, effects
           FROM txn_log WHERE dataset_id = $1 AND txn_id = 't1'",
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO txn_seq (dataset_id, seq, txn_id) VALUES ($1, 3, 't1-forged')")
        .bind(lake.ds.id)
        .execute(&lake.db)
        .await
        .unwrap();
    sqlx::query("SELECT pg_notify('liberty', $1)")
        .bind(lake.ds.id.to_string())
        .execute(&lake.db)
        .await
        .unwrap();
    assert!(matches!(
        ending(&mut sub).await,
        Some(End::Halted(HaltReason::LogGap { after: 1, found: 3 }))
    ));
}

/// Two nodes on one database, each with its own hub: a commit through one
/// reaches the other's listener with the same event.
#[sqlx::test]
async fn two_hubs_on_one_database_deliver_identical_streams(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let other = Store::from_pool(
        PgPoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(connect.clone()),
        OPTIONS,
    )
    .unwrap();
    let other_hub = Hub::new(other.clone(), ListenLimits::DEFAULT);
    let mut here = lake.listen(Listener::pair("a")).await;
    let mut there = other_hub
        .subscribe(&lake.ds, Listener::pair("a").to_spec(), None)
        .await
        .unwrap();
    commit(
        &other,
        &lake.ds,
        "t1",
        r#"[{"create":{"_id":"a","_type":"t"}}]"#,
    )
    .await;
    commit(
        &lake.store,
        &lake.ds,
        "t2",
        r#"[{"patch":{"id":"a","set":{"n":1}}}]"#,
    )
    .await;
    assert_eq!(events(&mut here, 2).await, events(&mut there, 2).await);
}

/// Count successful reads with rows from a dedicated listener hub. Empty
/// wake-up polls and the separate committing store cannot affect this count.
#[derive(Debug, Default)]
struct Reads(AtomicUsize);

impl PoolObserver for Reads {
    fn on_acquire(&self, _: &'static str, _: Duration) {}

    fn on_timeout(&self, _: &'static str) {}

    fn on_statement(&self, event: &StatementEvent<'_>) {
        if event.rows.is_some_and(|rows| rows > 0) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Reads {
    fn observe(lake: &mut Lake) -> Arc<Self> {
        let reads = Arc::new(Self::default());
        let store = lake.store.clone().with_pool_observer(reads.clone());
        lake.hub = Hub::new(
            store,
            ListenLimits {
                document_cache_bytes: 0,
                ..ListenLimits::DEFAULT
            },
        );
        reads
    }

    fn take(&self) -> usize {
        self.0.swap(0, Ordering::Relaxed)
    }
}

/// One patch per id, in a single transaction.
async fn update(lake: &Lake, ids: &[String], txn: &str, n: u32) {
    let patches = ids
        .iter()
        .map(|id| json!({"patch":{"id":id,"set":{"n":n}}}))
        .collect::<Vec<_>>();
    lake.commit(txn, &serde_json::to_string(&patches).unwrap())
        .await;
}

async fn sparse(lake: &Lake, watched: &str) -> Vec<Subscription> {
    let mut subscribers = Vec::new();
    for _ in 0..16 {
        let mut listener = Listener::pair(watched);
        listener.shape.result = true;
        listener.shape.previous = true;
        subscribers.push(lake.listen(listener).await);
    }
    subscribers
}

/// A global effects-only listener does not need bodies. All listeners
/// for the same id share the work and receive the same complete event.
/// Adding a type filter still needs every body to determine transitions.
#[sqlx::test]
async fn cold_batch_reads_only_bodies_needed_by_live_groups(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    const DOCS: usize = 128;
    let mut lake = Lake::new(pool, &connect).await;
    let ids = (0..DOCS).map(|i| format!("post{i:03}")).collect::<Vec<_>>();
    let seed = ids
        .iter()
        .map(|id| json!({"create":{"_id":id,"_type":"post","n":0}}))
        .collect::<Vec<_>>();
    lake.commit("seed", &serde_json::to_string(&seed).unwrap())
        .await;
    sequenced(&lake, 1).await;

    let reads = Reads::observe(&mut lake);
    let mut wildcard = Listener::new("*");
    wildcard.shape.effects = true;
    let mut global = lake.listen(wildcard).await;
    let mut subscribers = sparse(&lake, &ids[DOCS / 2]).await;
    reads.take();
    let start = Instant::now();
    update(&lake, &ids, "batch", 1).await;
    let expected = events(&mut subscribers[0], 1).await;
    for sub in &mut subscribers[1..] {
        assert_eq!(events(sub, 1).await, expected);
    }
    let delivered = start.elapsed();
    let sparse_reads = reads.take();
    assert_eq!(expected[0]["transactionTotalEvents"], 1);
    assert_eq!(expected[0]["previous"]["n"], 0);
    assert_eq!(expected[0]["result"]["n"], 1);
    let all = events(&mut global, DOCS).await;
    assert_eq!(all[DOCS / 2]["id"], expected[0]["id"]);
    assert_eq!(all[DOCS / 2]["effects"], expected[0]["effects"]);

    let mut typed = Listener::new("*[_type == 'post']");
    typed.shape.result = true;
    let mut dense = lake.listen(typed).await;
    reads.take();
    let start = Instant::now();
    update(&lake, &ids, "dense", 2).await;
    let seen = events(&mut dense, DOCS).await;
    let elapsed = start.elapsed();
    let dense_reads = reads.take();
    println!(
        "{DOCS} updates: sparse {sparse_reads} reads {delivered:?}, dense {dense_reads} reads {elapsed:?}"
    );
    for (event, id) in seen.iter().zip(&ids) {
        assert_eq!(event["documentId"], *id);
        assert_eq!(event["result"]["n"], 2);
    }
    assert_eq!(dense_reads, 9, "one log page and eight cold batches");
    assert_eq!(sparse_reads, 2, "one log page and one cold body");
}

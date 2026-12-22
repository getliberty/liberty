//! Who drains a busy dataset (migration 0124): three nodes committing to one
//! dataset do not queue behind each other's cycles on the sequencer lock; one
//! node leads and the others leave their commits to it. Every commit is still
//! stamped once, in hint order, without a gap.

use std::time::Duration;

use liberty_store::{CommitMode, Seq, Store};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::commit::fixture::{Lake, node, request};

/// Makes every stamping cycle of the test database take at least 40 ms
/// (a statement trigger on `txn_seq`), as a slow WAL flush would.
pub(crate) async fn slow_cycles(db: &PgPool) {
    sqlx::query(
        "CREATE FUNCTION public.test_slow_stamp() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN PERFORM pg_sleep(0.04); RETURN NULL; END $$",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_slow_stamp AFTER INSERT ON public.txn_seq
           FOR EACH STATEMENT EXECUTE FUNCTION public.test_slow_stamp()",
    )
    .execute(db)
    .await
    .unwrap();
}

/// Sequencer cycles of dataset `ds` waiting for its sequencer lock now.
pub(crate) async fn lock_waiters(db: &PgPool, ds: i32) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks
          WHERE locktype = 'advisory' AND NOT granted AND objsubid = 2
            AND classid = liberty_write.seq_lock_class()::oid AND objid = $1::oid",
    )
    .bind(ds)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Waits until some node leads (at most 3 s; without leases, never) and
/// the cycles queued before it ended (500 ms more).
async fn settle(db: &PgPool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let leases: i64 = sqlx::query_scalar("SELECT count(*) FROM public.sequencer_lease")
            .fetch_one(db)
            .await
            .unwrap();
        if leases > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// Commits creates through `store` until `stop` is set; how many.
async fn commit_until(
    store: Store,
    lake_ds: liberty_store::DatasetHandle,
    tag: usize,
    stop: tokio::sync::watch::Receiver<bool>,
) -> usize {
    let mut n = 0;
    while !*stop.borrow() {
        let id = format!("n{tag}-{n}");
        let create = format!(r#"[{{"create":{{"_id":"{id}","_type":"t"}}}}]"#);
        store
            .commit(&lake_ds, request(&id, &create, CommitMode::Commit))
            .await
            .unwrap();
        n += 1;
    }
    n
}

/// The log of `ds` after concurrent disjoint writers (`n{tag}-0..counts[tag]`)
/// committed while sequencing ran: every committed transaction is stamped once,
/// numbered `1..=total` without gaps, and every writer's own causal chain
/// (`n{tag}-0 < n{tag}-1 < ...`) appears in strict `seq` and `hint_lsn` order.
///
/// Two concurrent disjoint commits from different writers have no lock edge, so
/// `hint_lsn` (`pg_current_wal_insert_lsn()` read before `COMMIT`) can precede
/// another transaction's `hint_lsn` while becoming MVCC-visible one sequencer
/// cycle later. Checking global `stamped == by_hint` only holds when commits finish
/// before sequencing or carry a causal edge (`assert_log_in_hint_order`).
async fn assert_concurrent_log_valid(db: &PgPool, ds: i32, counts: &[usize]) {
    let total: usize = counts.iter().sum();
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT s.seq, s.txn_id
           FROM public.txn_seq s
          WHERE s.dataset_id = $1
          ORDER BY s.seq",
    )
    .bind(ds)
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(rows.len(), total, "every committed txn stamped once");
    let mut next_per_writer = vec![0_usize; counts.len()];
    for (idx, (seq, txn_id)) in rows.iter().enumerate() {
        assert_eq!(*seq, i64::try_from(idx + 1).unwrap(), "gap-free seq");
        let rest = txn_id
            .strip_prefix('n')
            .unwrap_or_else(|| panic!("unexpected txn_id: {txn_id}"));
        let (tag_str, n_str) = rest
            .split_once('-')
            .unwrap_or_else(|| panic!("unexpected txn_id: {txn_id}"));
        let tag: usize = tag_str.parse().unwrap();
        let n: usize = n_str.parse().unwrap();
        assert_eq!(
            n, next_per_writer[tag],
            "writer n{tag} commits must stay in causal seq order (saw {txn_id})"
        );
        next_per_writer[tag] += 1;
    }
    assert_eq!(next_per_writer, counts);
}

/// The log of `ds` is every committed transaction once, in hint order,
/// numbered 1..=n.
pub(crate) async fn assert_log_in_hint_order(db: &PgPool, ds: i32, committed: usize) {
    let (stamped, by_hint, seqs): (Vec<String>, Vec<String>, Vec<i64>) = sqlx::query_as(
        "SELECT array_agg(s.txn_id ORDER BY s.seq),
                array_agg(s.txn_id ORDER BY i.hint_lsn, i.txn_id),
                array_agg(s.seq ORDER BY s.seq)
           FROM public.txn_seq s JOIN public.txn_index i USING (dataset_id, txn_id)
          WHERE s.dataset_id = $1",
    )
    .bind(ds)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(stamped, by_hint);
    let numbered: Vec<i64> = (1..=i64::try_from(committed).unwrap()).collect();
    assert_eq!(seqs, numbered);
}

/// Three nodes commit to one dataset while each stamping cycle takes 40 ms.
/// Once the convoy has formed and a leader has taken over ([`settle`]), two
/// cycles rarely wait for the dataset's sequencer lock at the same time: the
/// leader's cycles run back to back and the other nodes defer to it.
/// Without a leader each node queues a cycle behind the running one, nearly
/// always. A leader that finds nothing to stamp releases its lease, so a slow
/// machine may see a short queue until the next one takes over.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn three_nodes_do_not_queue_behind_one_datasets_cycles(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    const SAMPLES: u32 = 120;
    let lake = Lake::new(pool, &connect).await;
    slow_cycles(&lake.db).await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let nodes = [lake.store.clone(), node(&connect), node(&connect)];
    let writers: Vec<_> = nodes
        .into_iter()
        .enumerate()
        .map(|(tag, store)| {
            tokio::spawn(commit_until(store, lake.ds.clone(), tag, stopped.clone()))
        })
        .collect();
    settle(&lake.db).await;
    let mut queued = 0;
    for _ in 0..SAMPLES {
        queued += u32::from(lock_waiters(&lake.db, lake.ds.id).await > 1);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop.send(true).unwrap();
    let mut counts = Vec::with_capacity(writers.len());
    for writer in writers {
        counts.push(writer.await.unwrap());
    }
    lake.sequenced().await;
    assert!(
        queued < SAMPLES / 4,
        "several cycles waited for the sequencer lock in {queued} of {SAMPLES} samples"
    );
    assert_concurrent_log_valid(&lake.db, lake.ds.id, &counts).await;
}

/// Gives a node that no longer runs the lease of `ds` for `secs`.
async fn dead_leader(db: &PgPool, ds: i32, secs: f64) {
    sqlx::query(
        "INSERT INTO public.sequencer_lease
         VALUES ($1, gen_random_uuid(), clock_timestamp() + make_interval(secs => $2))",
    )
    .bind(ds)
    .bind(secs)
    .execute(db)
    .await
    .unwrap();
}

/// Runs `node`'s sweeper until nothing of `ds` is pending (at most 10 s).
async fn sweep_until_sequenced(lake: &Lake, node: &Store) {
    let mut sweeper = node.sequencer_sweeper();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        sweeper.sweep().await.unwrap();
        let pending: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM public.txn_pending WHERE dataset_id = $1)
                  + (SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = $1)",
        )
        .bind(lake.ds.id)
        .fetch_one(&lake.db)
        .await
        .unwrap();
        if pending == 0 {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{pending} pending");
        tokio::time::sleep(sweeper.period()).await;
    }
}

async fn create(lake: &Lake, node: &Store, txn: &str) {
    let create = format!(r#"[{{"create":{{"_id":"{txn}","_type":"t"}}}}]"#);
    node.commit(&lake.ds, request(txn, &create, CommitMode::Commit))
        .await
        .unwrap();
}

/// Leader crash: the lease belongs to a node that died while leading. A
/// commit's own node defers to it, so the commit waits, until a sweeper
/// pass forces a cycle through the lease and stamps it.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn the_sweeper_stamps_commits_a_dead_leader_left(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    dead_leader(&lake.db, lake.ds.id, 30.0).await;
    create(&lake, &lake.store, "t1").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(lake.rows("txn_seq", "t1").await, 0, "a follower stamped");
    sweep_until_sequenced(&lake, &lake.store).await;
    assert_eq!(lake.rows("txn_seq", "t1").await, 1);
}

/// A listener that read the log up to seq 3 while a dead node held the
/// lease (the sweeper stamped those) resumes once the lease expired and
/// another node stamps: it reads 4..6, and the log is 1..6 in hint order.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_listener_resumes_across_a_change_of_leader(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let other = node(&connect);
    dead_leader(&lake.db, lake.ds.id, 1.0).await;
    for txn in ["t1", "t2", "t3"] {
        create(&lake, &lake.store, txn).await;
    }
    sweep_until_sequenced(&lake, &lake.store).await;
    let read = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 100)
        .await
        .unwrap();
    let resume = read.last().unwrap().seq;
    assert_eq!(resume, Seq::from(3));
    tokio::time::sleep(Duration::from_secs(1)).await;
    for txn in ["t4", "t5", "t6"] {
        create(&lake, &other, txn).await;
    }
    lake.sequenced().await;
    let later: Vec<(Seq, String)> = lake
        .store
        .log_since(&lake.ds, resume, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| (entry.seq, entry.txn.to_string()))
        .collect();
    let expected: Vec<(Seq, String)> = (4..=6).map(|n| (Seq::from(n), format!("t{n}"))).collect();
    assert_eq!(later, expected);
    assert_log_in_hint_order(&lake.db, lake.ds.id, 6).await;
}

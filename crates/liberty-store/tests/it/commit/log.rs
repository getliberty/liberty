//! Sequencing after commit (sequencer, sweeper, notify) and the log reads.
//! Human review: concurrency.

use std::time::Duration;

use liberty_store::Seq;
use sqlx::postgres::{PgConnectOptions, PgListener, PgPoolOptions};

use liberty_store::CommitMode;

use super::fixture::{Lake, node, request, txn};

/// S12: with two nodes' sequencers stamping one dataset, every read of the
/// log is a gap-free prefix (seq 1..=n) while commits keep arriving.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn log_readers_see_a_gap_free_prefix_with_two_sequencers(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    const COMMITS: usize = 40;
    let lake = Lake::new(pool, &connect).await;
    let other = node(&connect);
    let writers: Vec<_> = (0..COMMITS)
        .map(|i| {
            let store = if i % 2 == 0 {
                lake.store.clone()
            } else {
                other.clone()
            };
            let ds = lake.ds.clone();
            tokio::spawn(async move {
                let create = format!(r#"[{{"create":{{"_id":"d{i}","_type":"t"}}}}]"#);
                let commit = request(&format!("w{i}"), &create, CommitMode::Commit);
                store.commit(&ds, commit).await.unwrap();
            })
        })
        .collect();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let log = lake
            .store
            .log_since(&lake.ds, Seq::ORIGIN, 1000)
            .await
            .unwrap();
        let seqs: Vec<u64> = log.iter().map(|entry| entry.seq.get()).collect();
        let prefix: Vec<u64> = (1..=seqs.len() as u64).collect();
        assert_eq!(seqs, prefix, "a log read with a gap");
        if seqs.len() == COMMITS {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "only {} stamped",
            seqs.len()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for writer in writers {
        writer.await.unwrap();
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn sequencer_stamps_commits_in_order_without_gaps(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    for (i, mutation) in [
        r#"[{"create":{"_id":"a","_type":"t"}}]"#,
        r#"[{"patch":{"id":"a","set":{"x":1}}}]"#,
        r#"[{"delete":{"id":"a"}}]"#,
    ]
    .into_iter()
    .enumerate()
    {
        lake.commit(&format!("t{i}"), mutation).await.unwrap();
    }
    lake.sequenced().await;
    let log = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 10)
        .await
        .unwrap();
    let order: Vec<_> = log
        .iter()
        .map(|e| (e.seq.get(), e.txn.to_string()))
        .collect();
    assert_eq!(
        order,
        [(1, "t0".into()), (2, "t1".into()), (3, "t2".into())]
    );
    let revs: Vec<_> = log
        .iter()
        .map(|e| {
            e.documents[0]
                .previous_rev
                .as_ref()
                .map(ToString::to_string)
        })
        .collect();
    assert_eq!(revs, [None, Some("t0".into()), Some("t1".into())]);
    let tail = lake
        .store
        .log_since(&lake.ds, Seq::from(2), 10)
        .await
        .unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(
        lake.store.seq_of(&lake.ds, &txn("t1")).await.unwrap(),
        Some(Seq::from(2))
    );
    assert_eq!(
        lake.store.seq_of(&lake.ds, &txn("nope")).await.unwrap(),
        None
    );
}

/// Each document of a transaction gets its own effects and the mutations
/// that name it; both as stored compact text.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn log_since_slices_effects_and_mutations_per_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"b","_type":"t"}},{"create":{"_id":"a","_type":"t"}},
            {"patch":{"id":"b","set":{"x":1}}}]"#,
    )
    .await
    .unwrap();
    lake.sequenced().await;
    let log = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 10)
        .await
        .unwrap();
    let docs = &log[0].documents;
    let ids: Vec<_> = docs.iter().map(|d| d.id.to_string()).collect();
    assert_eq!(ids, ["a", "b"], "id order");
    assert!(
        docs[0].effects.starts_with(r#"{"apply":"#),
        "{}",
        docs[0].effects
    );
    assert_eq!(docs[0].mutations.matches(r#""create""#).count(), 1);
    assert_eq!(docs[1].mutations.matches(r#""create""#).count(), 1);
    assert!(
        docs[1].mutations.contains(r#""patch""#),
        "{}",
        docs[1].mutations
    );
    assert!(!docs[0].mutations.contains('\n') && !docs[0].effects.contains('\n'));
}

/// A transaction committed by a node that never sequenced it (gone) is
/// stamped by any node's sweeper.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn sweeper_stamps_rows_left_by_a_dead_node(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let body = r#"{"_id":"a","_type":"t","_rev":"orphan","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-01T00:00:00Z"}"#;
    sqlx::query(
        "SELECT liberty_write.commit_txn($1, 'orphan', now(), 'u1', '{}', '{}', '{}',
             '{c}', '{a}', '{\"\"}', ARRAY[now()], '{t}', ARRAY[$2],
             ARRAY[liberty_sql.shadow($2::jsonb)::text], '[]', '{}')",
    )
    .bind(lake.ds.id)
    .bind(body)
    .execute(&lake.db)
    .await
    .unwrap();
    assert_eq!(lake.rows("txn_pending", "orphan").await, 1);
    // The server's runner calls one pass per period; here, until stamped.
    let mut sweeper = lake.store.sequencer_sweeper();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while lake.rows("txn_seq", "orphan").await == 0 {
        assert!(tokio::time::Instant::now() < deadline, "never stamped");
        sweeper.sweep().await.unwrap();
        tokio::time::sleep(sweeper.period()).await;
    }
    assert_eq!(lake.rows("txn_seq", "orphan").await, 1);
}

/// Listeners are woken after the stamp, with the dataset id as payload.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn notify_is_sent_after_stamping(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let mut listener = PgListener::connect_with(&lake.db).await.unwrap();
    listener.listen("liberty").await.unwrap();
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    let woken = tokio::time::timeout(Duration::from_secs(10), listener.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(woken.payload(), lake.ds.id.to_string());
    assert_eq!(
        lake.rows("txn_seq", "t1").await,
        1,
        "stamped before the wake-up"
    );
}

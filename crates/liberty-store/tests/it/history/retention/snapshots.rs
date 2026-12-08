//! Periodic document snapshot writing and nearest-snapshot walk verification.

use std::num::NonZeroU32;
use std::time::Duration;

use liberty_core::HistoryLimits;
use liberty_store::{
    Author, CommitMode, HistoryPoint, ReadAccess, run_history_maintenance,
    run_history_maintenance_once,
};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::commit::fixture::{Lake, request, txn};
use crate::history::support::{ids, seq};

async fn commit_revs(lake: &Lake, start: usize, end: usize) {
    for step in start..=end {
        let txn = format!("r{step:03}");
        let mutations = if step == 1 {
            r#"[{"create":{"_id":"a","_type":"post","n":1}}]"#.to_owned()
        } else {
            format!(r#"[{{"patch":{{"id":"a","set":{{"n":{step}}}}}}}]"#)
        };
        let mut commit = request(&txn, &mutations, CommitMode::Commit);
        commit.author = Author::new("u1");
        lake.store.commit(&lake.ds, commit).await.unwrap();
    }
    lake.sequenced().await;
}

async fn drain_snapshots(lake: &Lake, every: u32) {
    let limits = HistoryLimits {
        maintenance_period: Duration::from_secs(60),
        snapshot_every: NonZeroU32::new(every),
        ..HistoryLimits::DEFAULT
    };
    for _ in 0..32 {
        let report = run_history_maintenance_once(&lake.store, limits)
            .await
            .unwrap();
        if !report.has_more {
            return;
        }
    }
    panic!("snapshot maintenance did not converge");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn snapshot_written_every_n_revisions_by_maintenance(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    commit_revs(&lake, 1, 12).await;
    drain_snapshots(&lake, 4).await;

    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT seq, txn_id, body FROM public.history_snapshots
          WHERE dataset_id = $1 AND doc_id = 'a' ORDER BY seq ASC",
    )
    .bind(lake.ds.id)
    .fetch_all(&lake.db)
    .await
    .unwrap();
    let seqs: Vec<i64> = rows.iter().map(|(seq, _, _)| *seq).collect();
    assert_eq!(seqs, [4, 8, 12], "snapshot at every 4th revision");
    for (seq, txn, body_text) in &rows {
        let body = Value::from_slice(body_text.as_bytes()).unwrap();
        assert_eq!(body.get("_rev").and_then(Value::as_str), Some(txn.as_str()));
        assert_eq!(
            body.get("n").map(Value::to_json_string),
            Some(seq.to_string())
        );
    }

    commit_revs(&lake, 13, 16).await;
    drain_snapshots(&lake, 4).await;
    let seqs_after: Vec<i64> = sqlx::query_scalar(
        "SELECT seq FROM public.history_snapshots
          WHERE dataset_id = $1 AND doc_id = 'a' ORDER BY seq ASC",
    )
    .bind(lake.ds.id)
    .fetch_all(&lake.db)
    .await
    .unwrap();
    assert_eq!(seqs_after, [4, 8, 12, 16]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn walk_uses_nearest_snapshot(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    commit_revs(&lake, 1, 25).await;
    drain_snapshots(&lake, 5).await;

    for step in [1usize, 5, 7, 10, 14, 20, 23, 25] {
        let rev = format!("r{step:03}");
        let docs = lake
            .store
            .documents_at(
                &lake.ds,
                ReadAccess::All,
                &ids(&["a"]),
                &HistoryPoint::Revision(rev.parse().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(docs.len(), 1, "step {step}");
        assert_eq!(
            docs[0].get("n").map(Value::to_json_string),
            Some(step.to_string()),
            "step {step}"
        );
    }

    let sql = include_str!("../../../../src/log/bodies/document_after.sql");
    let rows: Vec<(i32, i64, String, String)> = sqlx::query_as(sql)
        .bind(lake.ds.id)
        .bind(["a"])
        .bind(7_i64)
        .fetch_all(&lake.db)
        .await
        .unwrap();
    let seqs: Vec<(i32, i64)> = rows.iter().map(|(p, s, _, _)| (*p, *s)).collect();
    assert_eq!(
        seqs,
        [(0, 10), (1, 7), (1, 8), (1, 9), (1, 10)],
        "walk must start at nearest snapshot (10) and read only [7..=10]"
    );

    let exact: Vec<(i32, i64, String, String)> = sqlx::query_as(sql)
        .bind(lake.ds.id)
        .bind(["a"])
        .bind(10_i64)
        .fetch_all(&lake.db)
        .await
        .unwrap();
    assert_eq!(exact.len(), 1, "exact snapshot hit reads no log rows");
    assert_eq!((exact[0].0, exact[0].1), (0, 10));
}

/// Only the frequently changed document has a snapshot above the target.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn batch_combines_snapshot_rollback_and_current_row(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "r001",
        r#"[{"create":{"_id":"a","_type":"post","n":1}},
            {"create":{"_id":"b","_type":"post","n":9}}]"#,
    )
    .await
    .unwrap();
    commit_revs(&lake, 2, 5).await;
    drain_snapshots(&lake, 3).await;
    let at = seq(&lake, "r001").await;
    let docs = ids(&["a", "b"]);
    let values = lake
        .store
        .documents_after(&lake.ds, &[&docs[0], &docs[1]], at, &txn("r001"))
        .await
        .unwrap();
    let seen = values
        .into_iter()
        .map(|value| value.unwrap().get("n").unwrap().to_json_string())
        .collect::<Vec<_>>();
    assert_eq!(seen, ["1", "9"]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn maintenance_worker_stops_cleanly_on_shutdown(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    commit_revs(&lake, 1, 6).await;
    let limits = HistoryLimits {
        maintenance_period: Duration::from_secs(60),
        snapshot_every: NonZeroU32::new(3),
        ..HistoryLimits::DEFAULT
    };
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(run_history_maintenance(lake.store.clone(), limits, async {
        rx.await.unwrap();
    }));
    for _ in 0..100 {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.history_snapshots WHERE dataset_id = $1",
        )
        .bind(lake.ds.id)
        .fetch_one(&lake.db)
        .await
        .unwrap();
        if count == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tx.send(()).unwrap();
    handle.await.unwrap().unwrap();
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.history_snapshots WHERE dataset_id = $1")
            .bind(lake.ds.id)
            .fetch_one(&lake.db)
            .await
            .unwrap();
    assert_eq!(count, 2, "worker built snapshots before shutting down");
}

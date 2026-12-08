//! Shared helpers for history retention integration tests.

use std::time::Duration;

use liberty_core::HistoryLimits;
use liberty_store::{Author, CommitMode, run_history_maintenance_once};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::commit::fixture::{Lake, request};
use crate::history::support::lake;

pub(super) async fn backdate_txns(pool: &PgPool, ds_id: i32, txns: &[&str], days: i32) {
    let list: Vec<String> = txns.iter().map(|s| (*s).to_owned()).collect();
    for sql in [
        "UPDATE public.txn_index SET committed_at = committed_at - make_interval(days => $3) \
         WHERE dataset_id = $1 AND txn_id = ANY($2)",
        "UPDATE public.txn_log SET committed_at = committed_at - make_interval(days => $3) \
         WHERE dataset_id = $1 AND txn_id = ANY($2)",
        "UPDATE public.txn_docs SET committed_at = committed_at - make_interval(days => $3) \
         WHERE dataset_id = $1 AND txn_id = ANY($2)",
    ] {
        sqlx::query(sql)
            .bind(ds_id)
            .bind(&list)
            .bind(days)
            .execute(pool)
            .await
            .unwrap();
    }
}

pub(super) async fn set_retention(pool: &PgPool, ds_id: i32, interval_sql: &str) {
    sqlx::query(
        "INSERT INTO public.dataset_history (dataset_id, retention) VALUES ($1, $2::interval)
         ON CONFLICT (dataset_id) DO UPDATE SET retention = EXCLUDED.retention",
    )
    .bind(ds_id)
    .bind(interval_sql)
    .execute(pool)
    .await
    .unwrap();
}

pub(super) async fn drain_maintenance(lake: &Lake, limits: HistoryLimits) {
    for _ in 0..32 {
        let report = run_history_maintenance_once(&lake.store, limits)
            .await
            .unwrap();
        if !report.has_more {
            return;
        }
    }
    panic!("maintenance did not converge within 32 passes");
}

pub(super) fn no_snapshot_limits() -> HistoryLimits {
    HistoryLimits {
        maintenance_period: Duration::from_secs(60),
        snapshot_every: None,
        ..HistoryLimits::DEFAULT
    }
}

pub(super) async fn commit_one(lake: &Lake, txn: &str, author: &str, mutations: &str) {
    let mut commit = request(txn, mutations, CommitMode::Commit);
    commit.author = Author::new(author);
    lake.store.commit(&lake.ds, commit).await.unwrap();
    lake.sequenced().await;
}

pub(super) async fn seed_retention_lake(pool: PgPoolOptions, connect: &PgConnectOptions) -> Lake {
    let old: &[(&str, &str, &str)] = &[
        (
            "t1",
            "u1",
            r#"[{"create":{"_id":"a","_type":"post","n":1}},{"create":{"_id":"b","_type":"post","n":10}},{"create":{"_id":"c","_type":"post","n":100}}]"#,
        ),
        ("t2", "u2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        (
            "t3",
            "u1",
            r#"[{"patch":{"id":"a","set":{"n":3}}},{"delete":{"id":"c"}}]"#,
        ),
    ];
    let lake = lake(pool, connect, old).await;
    backdate_txns(&lake.db, lake.ds.id, &["t1", "t2", "t3"], 10).await;
    commit_one(&lake, "t4", "u3", r#"[{"patch":{"id":"a","set":{"n":4}}}]"#).await;
    set_retention(&lake.db, lake.ds.id, "5 days").await;
    lake
}

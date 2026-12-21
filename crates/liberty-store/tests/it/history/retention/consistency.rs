//! Log table consistency (`liberty_write.assert_logged` / no `OL900`) and
//! listener resume restart boundary tests after retention pruning.

use std::num::NonZeroU32;
use std::time::Duration;

use liberty_core::HistoryLimits;
use liberty_store::{HistoryPoint, ReadAccess, Seq};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{
    backdate_txns, commit_one, drain_maintenance, no_snapshot_limits, seed_retention_lake,
    set_retention,
};
use crate::commit::fixture::Lake;
use crate::history::support::{ids, seed_hot_family};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn retention_keeps_the_log_tables_consistent(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = seed_retention_lake(pool, &connect).await;
    drain_maintenance(&lake, no_snapshot_limits()).await;

    sqlx::query(
        "SELECT liberty_write.assert_logged(
           (SELECT count(*) FROM public.txn_seq s
             WHERE s.dataset_id = $1
               AND NOT EXISTS (
                 SELECT 1 FROM public.txn_index i
                   JOIN public.txn_log l ON l.dataset_id = i.dataset_id
                                        AND l.txn_id = i.txn_id
                                        AND l.committed_at = i.committed_at
                  WHERE i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id)),
           'retention-test')",
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();

    for (label, sql) in [
        (
            "txn_index",
            "SELECT count(*) FROM public.txn_index i WHERE i.dataset_id = $1 \
             AND NOT EXISTS (SELECT 1 FROM public.txn_seq s WHERE s.dataset_id = i.dataset_id AND s.txn_id = i.txn_id)",
        ),
        (
            "txn_docs",
            "SELECT count(*) FROM public.txn_docs d WHERE d.dataset_id = $1 \
             AND NOT EXISTS (SELECT 1 FROM public.txn_seq s WHERE s.dataset_id = d.dataset_id AND s.seq = d.seq)",
        ),
    ] {
        let orphans: i64 = sqlx::query_scalar(sql)
            .bind(lake.ds.id)
            .fetch_one(&lake.db)
            .await
            .unwrap();
        assert_eq!(orphans, 0, "no orphan {label} rows");
    }

    commit_one(
        &lake,
        "t5",
        "u1",
        r#"[{"delete":{"id":"a"}},{"delete":{"id":"b"}}]"#,
    )
    .await;
    let head_before = lake.store.log_head(&lake.ds).await.unwrap();
    set_retention(&lake.db, lake.ds.id, "0 seconds").await;
    drain_maintenance(&lake, no_snapshot_limits()).await;

    commit_one(
        &lake,
        "t6",
        "u1",
        r#"[{"create":{"_id":"z","_type":"post"}}]"#,
    )
    .await;
    let t6_seq = lake
        .store
        .seq_of(&lake.ds, &"t6".parse().unwrap())
        .await
        .unwrap()
        .expect("t6 sequenced");
    assert!(
        t6_seq.get() > head_before.get(),
        "seq must remain strictly monotonic after full prune: {t6_seq:?} <= {head_before:?}"
    );
    assert_eq!(lake.store.halted_datasets(), 0, "sequencer never halted");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn listener_resume_before_retention_is_a_restart(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = seed_retention_lake(pool, &connect).await;
    drain_maintenance(&lake, no_snapshot_limits()).await;

    for pruned in ["t1", "t2", "t3"] {
        let seq = lake
            .store
            .seq_of(&lake.ds, &pruned.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(
            seq, None,
            "pruned transaction {pruned} must answer None to force listener Opening::Reset"
        );
    }
    let t4_seq = lake
        .store
        .seq_of(&lake.ds, &"t4".parse().unwrap())
        .await
        .unwrap();
    assert!(
        t4_seq.is_some(),
        "unpruned transaction t4 remains resumable"
    );

    let live = lake
        .store
        .log_since(&lake.ds, Seq::ORIGIN, 100)
        .await
        .unwrap();
    let live_txns: Vec<&str> = live.iter().map(|e| e.txn.as_str()).collect();
    assert_eq!(live_txns, ["t4"]);
}

/// Combined retention + snapshots + `lastRevision`: pruning past an earlier
/// snapshot removes it while preserving later snapshots, `document_after`
/// matches post-retention revisions, and `lastRevision` of a doc deleted after
/// retention whose prior write was squashed returns the squashed body.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn retention_and_snapshots_and_last_revision_work_together(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    commit_one(
        &lake,
        "r1",
        "u1",
        r#"[{"create":{"_id":"a","_type":"post","n":1}},{"create":{"_id":"b","_type":"post","n":42}}]"#,
    )
    .await;
    for step in 2..=8 {
        let txn = format!("r{step}");
        let muts = format!(r#"[{{"patch":{{"id":"a","set":{{"n":{step}}}}}}}]"#);
        commit_one(&lake, &txn, "u1", &muts).await;
    }
    let snap_limits = HistoryLimits {
        maintenance_period: Duration::from_secs(60),
        snapshot_every: NonZeroU32::new(3),
        ..HistoryLimits::DEFAULT
    };
    drain_maintenance(&lake, snap_limits).await;
    let before_snaps: Vec<i64> = sqlx::query_scalar(
        "SELECT seq FROM public.history_snapshots WHERE dataset_id = $1 AND doc_id = 'a' ORDER BY seq",
    )
    .bind(lake.ds.id)
    .fetch_all(&lake.db)
    .await
    .unwrap();
    assert_eq!(before_snaps, [3, 6]);

    backdate_txns(&lake.db, lake.ds.id, &["r1", "r2", "r3", "r4"], 10).await;
    commit_one(&lake, "r9", "u1", r#"[{"delete":{"id":"b"}}]"#).await;
    set_retention(&lake.db, lake.ds.id, "5 days").await;
    drain_maintenance(&lake, snap_limits).await;

    let after_snaps: Vec<i64> = sqlx::query_scalar(
        "SELECT seq FROM public.history_snapshots WHERE dataset_id = $1 AND doc_id = 'a' ORDER BY seq",
    )
    .bind(lake.ds.id)
    .fetch_all(&lake.db)
    .await
    .unwrap();
    assert_eq!(after_snaps, [6], "snapshot <= cutoff deleted; seq 6 kept");

    let at_r5 = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &ids(&["a", "b"]),
            &HistoryPoint::Revision("r5".parse().unwrap()),
        )
        .await
        .unwrap();
    let nums: Vec<_> = at_r5
        .iter()
        .map(|d| d.get("n").map(Value::to_json_string))
        .collect();
    assert_eq!(nums, [Some("5".to_owned()), Some("42".to_owned())]);

    let last_b = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &ids(&["b"]),
            &HistoryPoint::LastRevision,
        )
        .await
        .unwrap();
    assert_eq!(last_b.len(), 1);
    assert_eq!(
        last_b[0].get("n").map(Value::to_json_string).as_deref(),
        Some("42"),
        "lastRevision of doc deleted after retention returns its squashed body"
    );
}

/// `log/since.sql` must keep `seq > ...` pushed into `txn_seq_pkey`'s
/// `Index Cond` via scalar `InitPlan` (0 rows removed by filter), even when a
/// `history_retention` watermark row is present.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn log_since_uses_index_range_scan_with_retention(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    seed_hot_family(&lake.db, lake.ds.id, 400).await;
    sqlx::query(
        "INSERT INTO public.history_retention (dataset_id, pruned_through_seq) VALUES ($1, 100)",
    )
    .bind(lake.ds.id)
    .execute(&lake.db)
    .await
    .unwrap();
    sqlx::query(
        "ANALYZE public.txn_seq, public.txn_index, public.txn_log, public.history_retention",
    )
    .execute(&lake.db)
    .await
    .unwrap();
    let lines: Vec<String> = sqlx::query_scalar(concat!(
        "EXPLAIN (ANALYZE, BUFFERS) ",
        include_str!("../../../../src/log/since.sql")
    ))
    .bind(lake.ds.id)
    .bind(250_i64)
    .bind(10_i64)
    .bind(i64::MAX)
    .fetch_all(&lake.db)
    .await
    .unwrap();
    let plan = lines.join("\n");
    assert!(
        plan.contains("Index Scan using txn_seq_pkey"),
        "expected txn_seq_pkey index scan:\n{plan}"
    );
    assert!(
        plan.contains("seq > GREATEST"),
        "expected seq range in Index Cond:\n{plan}"
    );
    assert!(
        !plan.contains("Rows Removed by Filter"),
        "expected 0 filtered rows in since.sql:\n{plan}"
    );
}

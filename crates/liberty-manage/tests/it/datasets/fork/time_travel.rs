//! Time-travel `dataset.fork` (`atTime` / `atRevision`) and retention
//! fail-closed tests through `liberty_manage::Service`.

use std::time::Duration;

use liberty_core::{HistoryLimits, Timestamp};
use liberty_manage::{Conflict, Error};
use liberty_store::run_history_maintenance_once;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::types::time::OffsetDateTime;

use super::{fork_cmd, fork_lake, import_and_sequence};
use crate::fake::{applied, mcp, refused, robot};

#[sqlx::test(migrations = false)]
async fn dataset_fork_time_travel_and_pruned_fail_closed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = fork_lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));

    let rev1 = import_and_sequence(
        &lake,
        "p1",
        "production",
        &[
            r#"{"_id":"a","_type":"post","v":1}"#.to_owned(),
            r#"{"_id":"b","_type":"post","v":1}"#.to_owned(),
        ],
    )
    .await;
    let prod_id: i32 = sqlx::query_scalar(
        "SELECT dataset_id FROM public.live_datasets WHERE project_id = 'p1' AND name = 'production'",
    )
    .fetch_one(lake.pool())
    .await
    .unwrap();
    // Separate rev1 from rev2 cleanly across whole-second import timestamps.
    for sql in [
        "UPDATE public.txn_index SET committed_at = committed_at - interval '10 seconds' WHERE dataset_id = $1 AND txn_id = $2",
        "UPDATE public.txn_log SET committed_at = committed_at - interval '10 seconds' WHERE dataset_id = $1 AND txn_id = $2",
        "UPDATE public.txn_docs SET committed_at = committed_at - interval '10 seconds' WHERE dataset_id = $1 AND txn_id = $2",
    ] {
        sqlx::query(sql)
            .bind(prod_id)
            .bind(rev1.as_str())
            .execute(lake.pool())
            .await
            .unwrap();
    }
    let t1: OffsetDateTime =
        sqlx::query_scalar("SELECT committed_at FROM public.txn_index WHERE txn_id = $1")
            .bind(rev1.as_str())
            .fetch_one(lake.pool())
            .await
            .unwrap();
    import_and_sequence(
        &lake,
        "p1",
        "production",
        &[
            r#"{"_id":"a","_type":"post","v":2}"#.to_owned(),
            r#"{"_id":"c","_type":"post","v":3}"#.to_owned(),
        ],
    )
    .await;

    let mut cmd_rev = fork_cmd("p1", "production", "from-rev");
    cmd_rev.at_revision = Some(rev1.clone());
    let out_rev = applied(&service, &admin, cmd_rev, None).await.unwrap();
    assert_eq!(out_rev.documents_copied, 2);
    assert!(out_rev.source_seq.is_some());

    let mut cmd_time = fork_cmd("p1", "production", "from-time");
    cmd_time.at_time = Some(Timestamp::try_from(t1).unwrap());
    let out_time = applied(&service, &admin, cmd_time, None).await.unwrap();
    assert_eq!(out_time.documents_copied, 2);

    let a_body: String = sqlx::query_scalar(
        "SELECT d.body FROM public.documents d
         JOIN public.live_datasets ds ON ds.dataset_id = d.dataset_id
         WHERE ds.project_id = 'p1' AND ds.name = 'from-rev' AND d.id = 'a'",
    )
    .fetch_one(lake.pool())
    .await
    .unwrap();
    assert!(a_body.contains("\"v\":1"), "{a_body}");

    let mut cmd_bad = fork_cmd("p1", "production", "bad");
    cmd_bad.at_revision = Some("unknown-txn".parse().unwrap());
    let bad = applied(&service, &admin, cmd_bad, None).await;
    refused(bad, |err| {
        matches!(err, Error::Conflict(Conflict::ForkRevisionNotFound))
    });

    // Prune rev1 via retention and verify ForkHistoryPruned.
    for sql in [
        "UPDATE public.txn_index SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1 AND txn_id = $2",
        "UPDATE public.txn_log SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1 AND txn_id = $2",
        "UPDATE public.txn_docs SET committed_at = committed_at - interval '10 days' WHERE dataset_id = $1 AND txn_id = $2",
    ] {
        sqlx::query(sql)
            .bind(prod_id)
            .bind(rev1.as_str())
            .execute(lake.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO public.dataset_history (dataset_id, retention) VALUES ($1, interval '5 days')",
    )
    .bind(prod_id)
    .execute(lake.pool())
    .await
    .unwrap();
    run_history_maintenance_once(
        &lake.store(),
        HistoryLimits {
            snapshot_every: None,
            ..HistoryLimits::DEFAULT
        },
    )
    .await
    .unwrap();

    let mut cmd_pruned = fork_cmd("p1", "production", "pruned");
    cmd_pruned.at_time = Some(Timestamp::try_from(t1 - Duration::from_hours(240)).unwrap());
    let pruned = applied(&service, &admin, cmd_pruned, None).await;
    refused(pruned, |err| {
        matches!(err, Error::Conflict(Conflict::ForkHistoryPruned))
    });

    // Chained time-travel fork right after HEAD fork succeeds immediately because
    // `ManageTx::commit` flushes baseline sequencing on the forked dataset.
    let mid = applied(
        &service,
        &admin,
        fork_cmd("p1", "from-rev", "chained-mid"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(mid.documents_copied, 2);
    let mid_at: OffsetDateTime = sqlx::query_scalar(
        "SELECT max(d.committed_at) FROM public.txn_docs d
         JOIN public.live_datasets ds ON ds.dataset_id = d.dataset_id
         WHERE ds.project_id = 'p1' AND ds.name = 'chained-mid'",
    )
    .fetch_one(lake.pool())
    .await
    .unwrap();
    let mut cmd_chain = fork_cmd("p1", "chained-mid", "chained-end");
    cmd_chain.at_time = Some(Timestamp::try_from(mid_at).unwrap());
    let chained = applied(&service, &admin, cmd_chain, None).await.unwrap();
    assert_eq!(chained.documents_copied, 2);
}

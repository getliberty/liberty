//! Reader gating under the durable-read watermark: log reads, history,
//! webhook cursors, project overview, and snapshot maintenance.

use std::num::{NonZeroU8, NonZeroU64};
use std::time::Duration;

use futures_util::TryStreamExt as _;
use liberty_core::{DocumentId, HistoryLimits, Timestamp};
use liberty_store::{
    EventsRequest, HistoryPoint, ManageCatalog, ReadAccess, ScopeIssuer, Seq, TransactionsRequest,
    run_history_maintenance_once,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{commit_and_stamp_async, pause_sequencer};
use crate::commit::fixture::{Lake, txn};
use crate::manage::tenancy::{instance, issuer};

fn doc(id: &str) -> DocumentId {
    id.parse().unwrap()
}

fn all_transactions() -> TransactionsRequest {
    TransactionsRequest {
        ids: None,
        identified_only: false,
        authors: None,
        from: None,
        to: None,
        from_time: None,
        to_time: None,
        reverse: false,
        limit: Some(NonZeroU64::new(10).unwrap()),
        mutations: false,
    }
}

/// Asserts that every log, history, rollback and overview reader of `lake`
/// sees at most `t1` (seq 1) and never observes `t2` (seq 2).
async fn assert_readers_stop_at_seq_1(lake: &Lake, scope_issuer: &ScopeIssuer) {
    let ds = &lake.ds;
    assert_eq!(lake.store.log_head(ds).await.unwrap(), Seq::from(1));
    assert_eq!(
        lake.store.seq_of(ds, &txn("t1")).await.unwrap(),
        Some(Seq::from(1))
    );
    assert_eq!(lake.store.seq_of(ds, &txn("t2")).await.unwrap(), None);

    let seqs = |entries: Vec<liberty_store::LogEntry>| {
        entries.into_iter().map(|e| e.seq).collect::<Vec<_>>()
    };
    assert_eq!(
        seqs(lake.store.log_since(ds, Seq::ORIGIN, 10).await.unwrap()),
        [Seq::from(1)]
    );
    assert_eq!(
        seqs(
            lake.store
                .follow_log(ds, Seq::ORIGIN, 10)
                .await
                .unwrap()
                .entries
        ),
        [Seq::from(1)]
    );

    let txns: Vec<_> = lake
        .store
        .history_transactions(ds, ReadAccess::All, all_transactions())
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(txns.len(), 1);
    assert_eq!(txns[0].txn, txn("t1"));

    let events = lake
        .store
        .document_events(
            ds,
            ReadAccess::All,
            &EventsRequest {
                id: doc("d1"),
                before: None,
                limit: 10.try_into().unwrap(),
            },
        )
        .await
        .unwrap();
    assert_eq!(events.events.len(), 1);
    assert_eq!(events.events[0].seq, Seq::from(1));

    assert!(
        lake.store
            .documents_at(
                ds,
                ReadAccess::All,
                &[doc("d1")],
                &HistoryPoint::Revision("t2".parse().unwrap())
            )
            .await
            .unwrap()
            .is_empty()
    );
    let future: Timestamp = "2099-01-01T00:00:00Z".parse().unwrap();
    for point in [HistoryPoint::Time(future), HistoryPoint::LastRevision] {
        let docs = lake
            .store
            .documents_at(ds, ReadAccess::All, &[doc("d1")], &point)
            .await
            .unwrap();
        assert_eq!(docs.len(), 1, "{point:?}");
        assert_eq!(
            docs[0].get("_rev").and_then(|v| v.as_str()),
            Some("t1"),
            "{point:?}"
        );
    }

    // Rolling back to durable seq 1 still succeeds through unflushed seq 2.
    let body = lake
        .store
        .document_after(ds, &doc("d1"), Seq::from(1), &txn("t1"))
        .await
        .unwrap()
        .expect("d1 existed after t1");
    assert_eq!(body.get("_rev").and_then(|v| v.as_str()), Some("t1"));

    let mut tx = lake.store.manage().begin().await.unwrap();
    let scope = instance(scope_issuer, &mut tx).await;
    let activity = ManageCatalog::dataset_activity(
        &mut tx,
        &scope,
        &ds.scope.project,
        NonZeroU8::new(10).unwrap(),
        100,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let row = activity
        .iter()
        .find(|r| r.name == ds.scope.dataset)
        .expect("dataset");
    assert_eq!(row.head_seq, Some(1));
}

/// Every reader hides stamps whose guard row has `commit_lsn IS NULL` or
/// `commit_lsn > pg_current_wal_flush_lsn()`, and exposes them once
/// published and flushed.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn unflushed_async_stamps_are_hidden_from_every_reader_until_flushed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let ds = lake.ds.id;
    let holder = pause_sequencer(&lake.db, ds).await;

    lake.commit("t1", r#"[{"create":{"_id":"d1","_type":"post","v":1}}]"#)
        .await
        .unwrap();
    sqlx::query("SELECT * FROM liberty_write.sequence($1, 10)")
        .bind(ds)
        .execute(&lake.db)
        .await
        .unwrap();
    assert_eq!(
        commit_and_stamp_async(
            &lake,
            holder,
            "t2",
            r#"[{"patch":{"id":"d1","set":{"v":2}}}]"#
        )
        .await,
        (Some(2), 1)
    );

    let guards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.sequencer_pending_flush
          WHERE dataset_id = $1 AND lo_seq = 2 AND hi_seq = 2 AND commit_lsn IS NULL",
    )
    .bind(ds)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(guards, 1);
    let scope_issuer = issuer(&lake.store);
    assert_readers_stop_at_seq_1(&lake, &scope_issuer).await;

    // Webhook cursor creation must not initialize past durable seq 1.
    sqlx::query(
        "INSERT INTO public.webhooks (webhook_id, project_id, dataset_name, name, url,
                                      http_method, api_version, rule, created_by, created_at)
         VALUES ('wh1', $1, $2, 'h', 'https://example.test', 'POST', 'v2025-02-19', '{}', 'u1',
                 now() + interval '1 hour')",
    )
    .bind(lake.ds.scope.project.as_ref())
    .bind(lake.ds.scope.dataset.as_str())
    .execute(&lake.db)
    .await
    .unwrap();
    let cursor = lake
        .store
        .webhook_outbox()
        .lock_cursor(&lake.ds, Duration::from_secs(3600))
        .await
        .unwrap()
        .expect("cursor");
    assert_eq!(cursor.seq(), Seq::from(1));
    drop(cursor);

    // History maintenance must not advance `snapshot_scanned_seq` past 1.
    run_history_maintenance_once(&lake.store, HistoryLimits::DEFAULT)
        .await
        .unwrap();
    let scanned: i64 = sqlx::query_scalar(
        "SELECT coalesce((SELECT snapshot_scanned_seq FROM public.history_retention WHERE dataset_id = $1), 0)",
    )
    .bind(ds)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!(scanned, 1);

    // Guard row with future LSN (> pg_current_wal_flush_lsn()): still hidden.
    sqlx::query(
        "UPDATE public.sequencer_pending_flush
            SET commit_lsn = pg_current_wal_insert_lsn() + 100000000
          WHERE dataset_id = $1 AND hi_seq = 2",
    )
    .bind(ds)
    .execute(&lake.db)
    .await
    .unwrap();
    assert_readers_stop_at_seq_1(&lake, &scope_issuer).await;

    // Reset to NULL and flush via `publish_sequenced(ds, true)`: now visible.
    sqlx::query(
        "UPDATE public.sequencer_pending_flush SET commit_lsn = NULL WHERE dataset_id = $1",
    )
    .bind(ds)
    .execute(&lake.db)
    .await
    .unwrap();
    let (newly_durable, unflushed): (bool, bool) = sqlx::query_as(
        "SELECT newly_durable, unflushed FROM liberty_write.publish_sequenced($1, true)",
    )
    .bind(ds)
    .fetch_one(&lake.db)
    .await
    .unwrap();
    assert_eq!((newly_durable, unflushed), (true, false));
    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::from(2));
    assert_eq!(
        lake.store.seq_of(&lake.ds, &txn("t2")).await.unwrap(),
        Some(Seq::from(2))
    );
    let last = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &[doc("d1")],
            &HistoryPoint::LastRevision,
        )
        .await
        .unwrap();
    assert_eq!(last[0].get("_rev").and_then(|v| v.as_str()), Some("t2"));
    let txns: Vec<_> = lake
        .store
        .history_transactions(&lake.ds, ReadAccess::All, all_transactions())
        .into_stream()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(txns.len(), 2);
}

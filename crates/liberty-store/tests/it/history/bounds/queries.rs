//! History read bounds:
//! - EB1: `events_page_reads_o_limit_rows` (deterministic Postgres tuple count over 10,000 writes)
//! - HB3: `time_probe_reads_o_log_n_rows` (`EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)`)

use std::num::NonZeroUsize;

use liberty_core::DocumentId;
use liberty_store::{EventsRequest, HistoryPoint, ReadAccess, Seq, Store};
use serde_json::Value as Json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};

use super::super::support::seed_hot_family;
use crate::commit::fixture::Lake;
use crate::fixture;

/// Runs one `document_events` call on a dedicated 1-connection pool (closed
/// afterwards so Postgres flushes backend stats) and returns the page plus
/// total `txn_docs` index + seq tuples read in Postgres.
///
/// A backend flushes its pending table stats on exit, and only then leaves
/// `pg_stat_activity` (`before_shmem_exit` runs before `on_shmem_exit`).
/// Closing the pool only asks it to exit, so the counters are read once the
/// probe's backend is gone: reading them earlier races that exit (0 tuples
/// under load), and the next probe's `pg_stat_reset` would race it too.
async fn measure_events_page(
    connect: &PgConnectOptions,
    admin: &PgPool,
    ds: &liberty_store::DatasetHandle,
    req: &EventsRequest,
) -> (liberty_store::EventsPage, i64) {
    sqlx::query("SELECT pg_stat_reset()")
        .execute(admin)
        .await
        .unwrap();
    let probe_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(connect.clone());
    let store = Store::from_pool(probe_pool.clone(), fixture::OPTIONS).unwrap();
    let backend = backend_pid(&probe_pool).await;
    let page = store
        .document_events(ds, ReadAccess::All, req)
        .await
        .unwrap();
    assert_eq!(
        backend_pid(&probe_pool).await,
        backend,
        "the probe pool reconnected: its tuple counts span two backends"
    );
    drop(store);
    probe_pool.close().await;
    wait_for_backend_exit(admin, backend).await;
    sqlx::query("SELECT pg_stat_clear_snapshot()")
        .execute(admin)
        .await
        .unwrap();
    let idx_read: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(idx_tup_read), 0)::bigint
           FROM pg_stat_user_indexes WHERE relname = 'txn_docs'",
    )
    .fetch_one(admin)
    .await
    .unwrap();
    let seq_read: i64 = sqlx::query_scalar(
        "SELECT coalesce(seq_tup_read, 0)::bigint
           FROM pg_stat_user_tables WHERE relname = 'txn_docs'",
    )
    .fetch_one(admin)
    .await
    .unwrap();
    (page, idx_read + seq_read)
}

/// The process id of the backend serving `pool`'s (one) connection.
async fn backend_pid(pool: &PgPool) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Waits until backend `pid` has left `pg_stat_activity` (its stats flushed).
async fn wait_for_backend_exit(admin: &PgPool, pid: i32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let alive: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1)")
                .bind(pid)
                .fetch_one(admin)
                .await
                .unwrap();
        if !alive {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "probe backend {pid} still open 30 s after its pool closed"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// EB1: paginating a 10,000-write family reads O(limit) rows per page, never O(writes).
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn events_page_reads_o_limit_rows(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    seed_hot_family(&lake.db, lake.ds.id, 10_000).await;
    let id: DocumentId = "hot".parse().unwrap();
    let check = |limit: usize, before: Option<Seq>, max_rows: i64| {
        let (connect, db, ds, id) = (
            connect.clone(),
            lake.db.clone(),
            lake.ds.clone(),
            id.clone(),
        );
        async move {
            let req = EventsRequest {
                id,
                limit: NonZeroUsize::new(limit).unwrap(),
                before,
            };
            let (page, rows) = measure_events_page(&connect, &db, &ds, &req).await;
            assert_eq!(page.events.len(), limit);
            assert!(page.next.is_some());
            assert!(
                rows > 0 && rows < max_rows,
                "limit={limit} read {rows} tuples (max {max_rows})"
            );
            page
        }
    };
    let page1 = check(100, None, 1_000).await;
    let page2 = check(100, page1.next, 1_000).await;
    let _page3 = check(20, page2.next, 300).await;

    // Early exit: an absent version id on a 10,000-write family reads only the
    // O(k) checkpoint and scans zero batch rows.
    let missing_req = EventsRequest {
        id: "versions.missing.hot".parse().unwrap(),
        limit: NonZeroUsize::new(100).unwrap(),
        before: None,
    };
    let (empty, absent_rows) =
        measure_events_page(&connect, &lake.db, &lake.ds, &missing_req).await;
    assert_eq!(empty.events, Vec::new());
    assert_eq!(empty.next, None);
    assert!(
        absent_rows > 0 && absent_rows <= 20,
        "absent version read {absent_rows} txn_docs tuples (expected checkpoint only)"
    );

    // Pure backward Index Only Scan on `family.sql` (no Sort / Incremental Sort).
    let family_sql = include_str!("../../../../src/history/events/family.sql");
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    let explain: Json = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {family_sql}"
    )))
    .bind(lake.ds.id)
    .bind("hot")
    .bind(i64::MAX)
    .bind(202_i64)
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        has_forbidden_node(&explain[0]["Plan"]),
        None,
        "family.sql used a scan/sort node:\n{explain}"
    );
    conn.close().await.unwrap();
}

fn sum_plan_metric(node: &Json, key: &str) -> i64 {
    let own = node.get(key).and_then(Json::as_i64).unwrap_or(0);
    let children: i64 = node
        .get("Plans")
        .and_then(Json::as_array)
        .map_or(0, |arr| arr.iter().map(|c| sum_plan_metric(c, key)).sum());
    own + children
}

fn initplan_loops(node: &Json, node_type: &str) -> Option<i64> {
    if node.get("Parent Relationship").and_then(Json::as_str) == Some("InitPlan")
        && node.get("Node Type").and_then(Json::as_str) == Some(node_type)
    {
        return node.get("Actual Loops").and_then(Json::as_i64);
    }
    node.get("Plans")
        .and_then(Json::as_array)
        .and_then(|arr| arr.iter().find_map(|c| initplan_loops(c, node_type)))
}

fn has_forbidden_node(node: &Json) -> Option<String> {
    let ty = node.get("Node Type").and_then(Json::as_str).unwrap_or("");
    if matches!(
        ty,
        "Seq Scan" | "Bitmap Heap Scan" | "Sort" | "Incremental Sort"
    ) {
        return Some(ty.to_owned());
    }
    node.get("Plans")
        .and_then(Json::as_array)
        .and_then(|arr| arr.iter().find_map(has_forbidden_node))
}

/// HB3: `documents/<id>?time=<t>` before 5,000 writes of one family reads O(log n)
/// index rows and zero filtered-out heap rows, in both custom and generic plans.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn time_probe_reads_o_log_n_rows(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let before_first = seed_hot_family(&lake.db, lake.ds.id, 5_000).await;
    let found = lake
        .store
        .documents_at(
            &lake.ds,
            ReadAccess::All,
            &["hot".parse().unwrap(), "drafts.hot".parse().unwrap()],
            &HistoryPoint::Time(before_first),
        )
        .await
        .unwrap();
    assert!(found.is_empty());

    let sql = include_str!("../../../../src/history/last_writes_time.sql");
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    // Warm the new backend's relcache for `durable_seq_ceiling` so the
    // InitPlan buffer check measures query work rather than one-time catalog loads.
    let _: i64 = sqlx::query_scalar("SELECT liberty_write.durable_seq_ceiling($1)")
        .bind(lake.ds.id)
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let explain: Json = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql}"
    )))
    .bind(lake.ds.id)
    .bind(vec!["hot".to_owned(), "drafts.hot".to_owned()])
    .bind(before_first.to_offset_date_time())
    .fetch_one(&mut conn)
    .await
    .unwrap();
    let plan = &explain[0]["Plan"];
    assert_eq!(
        sum_plan_metric(plan, "Rows Removed by Filter"),
        0,
        "{explain}"
    );
    let buffers = plan["Shared Hit Blocks"].as_i64().unwrap_or(0)
        + plan["Shared Read Blocks"].as_i64().unwrap_or(0);
    assert!(buffers <= 30, "buffers={buffers}:\n{explain}");
    assert_eq!(has_forbidden_node(plan), None, "{explain}");
    assert_eq!(
        initplan_loops(plan, "Result"),
        Some(1),
        "durable_seq_ceiling must run once in a scalar InitPlan:\n{explain}"
    );

    sqlx::raw_sql("SET plan_cache_mode = force_generic_plan")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PREPARE hb3_probe AS {sql}")))
        .execute(&mut conn)
        .await
        .unwrap();
    let generic: Json = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE hb3_probe({}, '{{hot,drafts.hot}}', '{}')",
        lake.ds.id,
        before_first.event_text()
    )))
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        sum_plan_metric(&generic[0]["Plan"], "Rows Removed by Filter"),
        0
    );
    assert_eq!(has_forbidden_node(&generic[0]["Plan"]), None, "{generic}");
    conn.close().await.unwrap();
}

//! `project.overview`'s plans: no statement scans documents, the
//! transaction log or the webhook tables, or reads a whole index range of
//! them before its limit, even under a generic plan (the plan a cached
//! prepared statement may switch to).

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::overview::seed;

const DATASETS_SQL: &str = include_str!("../../../src/manage/projects/overview/datasets.sql");
const MEMBERS_SQL: &str = include_str!("../../../src/manage/projects/overview/members.sql");
const WEBHOOKS_SQL: &str = include_str!("../../../src/manage/projects/overview/webhooks.sql");

/// The generic plan of `sql` (as `PREPARE`d) for `execute`.
async fn generic_plan(pool: &PgPool, sql: &str, execute: &str) -> String {
    let mut conn = pool.acquire().await.unwrap();
    for statement in [
        "SET plan_cache_mode = force_generic_plan; DEALLOCATE ALL".to_owned(),
        format!("PREPARE overview AS {sql}"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (COSTS OFF) EXECUTE overview{execute}"
    )))
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    plan.join("\n")
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn no_statement_scans_documents_the_log_or_webhooks(pool: PgPool) {
    seed(&pool, 400, 20).await;
    for sql in [
        "INSERT INTO datasets (project_id, name, acl_mode, created_by)
         SELECT 'p1', 'x' || g, 'public', 'u' FROM generate_series(1, 40) g",
        "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
         SELECT d.dataset_id, 'd' || g, 't', 'r', '{}',
                '{\"_createdAt\": \"x\", \"_updatedAt\": \"x\"}', now(), now()
         FROM datasets d, generate_series(1, 400) g WHERE d.name LIKE 'x%'",
        "INSERT INTO txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT d.dataset_id, 'x' || g, now() - make_interval(mins => g), '0/1'::pg_lsn + g, '{}', '{}'
         FROM datasets d, generate_series(1, 300) g WHERE d.name LIKE 'x%'",
        "INSERT INTO txn_log (dataset_id, txn_id, committed_at, mutations, effects)
         SELECT dataset_id, txn_id, committed_at, '[]', '{}' FROM txn_index WHERE txn_id LIKE 'x%'",
        "INSERT INTO txn_seq (dataset_id, seq, txn_id)
         SELECT dataset_id, row_number() OVER (PARTITION BY dataset_id ORDER BY txn_id), txn_id
         FROM txn_index WHERE txn_id LIKE 'x%' AND txn_id > 'x2'",
        "INSERT INTO txn_pending (dataset_id, hint_lsn, txn_id)
         SELECT dataset_id, hint_lsn, txn_id FROM txn_index WHERE txn_id LIKE 'x1%'",
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                               api_version, rule, created_by)
         SELECT 'h' || g, 'p1', '*', 'Hook ' || g, 'https://example.test/', 'POST', 'v1', '{}', 'u'
         FROM generate_series(1, 20) g",
        "INSERT INTO webhook_messages (message_id, webhook_id, project_id, dataset_name,
                                       document_id, transaction_id, transaction_time, operation,
                                       payload, status)
         SELECT 'm' || g, 'h' || (g % 20 + 1), 'p1', 'busy', 'd' || g, 't', now(), 'create', '{}',
                CASE WHEN g % 10 = 0 THEN 'queued' ELSE 'success' END
         FROM generate_series(1, 20000) g",
        "INSERT INTO webhook_attempts (attempt_id, message_id, webhook_id, project_id,
                                       started_at, duration_ms, result_code, failure_reason)
         SELECT 'a' || g, 'm' || g, 'h' || (g % 20 + 1), 'p1',
                now() - make_interval(mins => g), 1, 200, NULL
         FROM generate_series(1, 20000) g",
        "ANALYZE",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let ids = "(ARRAY['p1'], 'p1'";
    for (sql, execute, index) in [
        (
            DATASETS_SQL,
            format!("{ids}, 8, 10001)"),
            Some("documents_pkey"),
        ),
        (MEMBERS_SQL, format!("{ids})"), None),
        (
            WEBHOOKS_SQL,
            format!("{ids}, 86400, 10001)"),
            Some("webhook_messages_pending"),
        ),
    ] {
        let plan = generic_plan(&pool, sql, &execute).await;
        assert!(plan.contains("$1"), "not the generic plan:\n{plan}");
        if let Some(index) = index {
            assert!(plan.contains(index), "{index} unused:\n{plan}");
        }
        // A bitmap scan reads its whole index range before any `LIMIT`.
        for scan in ["Seq Scan on", "Bitmap Heap Scan on"] {
            for table in ["documents", "txn_", "webhook_"] {
                let scanned = format!("{scan} {table}");
                assert!(!plan.contains(&scanned), "{scanned}:\n{plan}");
            }
        }
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn storage_probes_project_index(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut conn = crate::assets::asset_catalog(pool, &connect).await;
    // A single tenant gives the GC index the same ordering at the same
    // cost. Model claims over time across tenants sharing these blobs.
    // Repeated identical timestamps also permit a PG18 GC index skip scan.
    sqlx::raw_sql(
        "INSERT INTO projects (project_id,organization_id,display_name)
         SELECT 'other' || g, 'default', 'Other' FROM generate_series(1, 8) g;
         INSERT INTO asset_claims (project_id,sha256,last_claimed)
         SELECT p.project_id, b.sha256, now() - make_interval(secs => b.size)
         FROM projects p CROSS JOIN asset_blobs b
         WHERE p.project_id LIKE 'other%';
         ANALYZE asset_claims",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    let sql = include_str!("../../../src/manage/projects/overview/storage.sql");
    let execute = "EXECUTE totals(ARRAY['p1'], 'p1', 10001)";
    let plan = crate::assets::asset_plan(&mut conn, "totals", sql, execute).await;
    for index in ["documents_pkey", "asset_claims_project", "asset_blobs_pkey"] {
        assert!(plan.contains(index), "no scan of {index}:\n{plan}");
    }
}

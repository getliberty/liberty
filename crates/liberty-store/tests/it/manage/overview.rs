//! `project.overview`'s statements (`manage/projects/overview/`): counts
//! stop at the cap and say so, and the webhook window bounds the attempts
//! counted. Their plans: `overview_plans`.

use std::num::NonZeroU8;
use std::time::Duration;

use liberty_core::{ManagementLimits, ProjectId};
use liberty_store::{CappedCount, ManageCatalog, StoreError};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::tenancy::{instance, issuer};
use crate::fixture::store;

const TOP: NonZeroU8 = ManagementLimits::OVERVIEW_DATASETS;
const DAY: Duration = ManagementLimits::OVERVIEW_WINDOW;

/// Project `p1` with datasets `quiet` (no commits) and `busy`; `busy`
/// holds `documents` documents, three sequenced transactions and
/// `pending` unsequenced ones. Answers `busy`'s id.
pub(super) async fn seed(pool: &PgPool, documents: i32, pending: i32) -> i32 {
    for sql in [
        "INSERT INTO projects (project_id, organization_id, display_name) VALUES ('p1', 'default', 'P1')",
        "INSERT INTO datasets (project_id, name, acl_mode, created_by)
         VALUES ('p1', 'quiet', 'public', 'u'), ('p1', 'busy', 'public', 'u')",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    let busy: i32 = sqlx::query_scalar("SELECT dataset_id FROM datasets WHERE name = 'busy'")
        .fetch_one(pool)
        .await
        .unwrap();
    let statements = [
        (
            "INSERT INTO documents (dataset_id, id, type, rev, body, idx, created_at, updated_at)
             SELECT $1, 'd' || g, 't', 'r', '{}',
                    '{\"_createdAt\": \"x\", \"_updatedAt\": \"x\"}', now(), now()
             FROM generate_series(1, $2) g",
            documents,
        ),
        (
            "INSERT INTO txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
             SELECT $1, 't' || g, now() - make_interval(mins => 100 - g), '0/1'::pg_lsn + g,
                    '{}', '{}'
             FROM generate_series(1, $2) g",
            3 + pending,
        ),
        (
            "INSERT INTO txn_log (dataset_id, txn_id, committed_at, mutations, effects)
             SELECT i.dataset_id, i.txn_id, i.committed_at, '[]', '{}'
             FROM generate_series(1, $2) g
             JOIN txn_index i ON i.dataset_id = $1 AND i.txn_id = 't' || g",
            3 + pending,
        ),
        (
            "INSERT INTO txn_seq (dataset_id, seq, txn_id)
             SELECT $1, g, 't' || g FROM generate_series(1, $2) g",
            3,
        ),
        (
            "INSERT INTO txn_pending (dataset_id, hint_lsn, txn_id)
             SELECT $1, '0/1'::pg_lsn + g, 't' || g FROM generate_series(4, 3 + $2) g",
            pending,
        ),
    ];
    for (sql, n) in statements {
        sqlx::query(sql)
            .bind(busy)
            .bind(n)
            .execute(pool)
            .await
            .unwrap();
    }
    busy
}

fn p1() -> ProjectId {
    "p1".parse().unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn counts_stop_at_the_cap_and_say_so(pool: PgPoolOptions, connect: PgConnectOptions) {
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    seed(&raw, 4, 2).await;
    let store = store(pool, &connect);
    let mut tx = store.manage().begin().await.unwrap();
    let scope = instance(&issuer(&store), &mut tx).await;

    let capped = ManageCatalog::dataset_activity(&mut tx, &scope, &p1(), TOP, 3)
        .await
        .unwrap();
    let names: Vec<_> = capped.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["busy", "quiet"], "most recently committed first");
    let busy = &capped[0];
    assert_eq!(
        busy.documents,
        CappedCount {
            value: 3,
            capped: true
        }
    );
    assert_eq!(
        busy.unsequenced,
        CappedCount {
            value: 2,
            capped: false
        }
    );
    assert_eq!(busy.head_seq, Some(3));
    assert!(busy.last_commit_at.is_some() && busy.oldest_unsequenced_at.is_some());
    assert!(busy.oldest_unsequenced_at > busy.last_commit_at);
    let quiet = &capped[1];
    assert_eq!((quiet.head_seq, quiet.last_commit_at), (None, None));
    assert_eq!(
        quiet.documents,
        CappedCount {
            value: 0,
            capped: false
        }
    );

    let exact = ManageCatalog::dataset_activity(&mut tx, &scope, &p1(), TOP, 4)
        .await
        .unwrap();
    assert_eq!(
        exact[0].documents,
        CappedCount {
            value: 4,
            capped: false
        }
    );
    let first = ManageCatalog::dataset_activity(&mut tx, &scope, &p1(), NonZeroU8::MIN, 4)
        .await
        .unwrap();
    assert_eq!(first.len(), 1, "at most `top` datasets");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn the_window_bounds_the_attempts_counted(pool: PgPoolOptions, connect: PgConnectOptions) {
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    seed(&raw, 0, 0).await;
    for sql in [
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                               api_version, rule, created_by, is_disabled)
         VALUES ('h1', 'p1', '*', 'One', 'https://example.test/', 'POST', 'v1', '{}', 'u', false),
                ('h2', 'p1', '*', 'Two', 'https://example.test/', 'POST', 'v1', '{}', 'u', true)",
        "INSERT INTO webhook_messages (message_id, webhook_id, project_id, dataset_name,
                                       document_id, transaction_id, transaction_time, operation,
                                       payload, status)
         SELECT 'm' || g, 'h1', 'p1', 'busy', 'd' || g, 't', now(), 'create', '{}',
                (ARRAY['queued', 'sending', 'transientFailure', 'success', 'failure'])[g]
         FROM generate_series(1, 5) g",
        "INSERT INTO webhook_attempts (attempt_id, message_id, webhook_id, project_id,
                                       started_at, duration_ms, result_code, failure_reason)
         VALUES ('a1', 'm4', 'h1', 'p1', now() - interval '25 hours', 1, 500, 'http'),
                ('a2', 'm4', 'h1', 'p1', now() - interval '2 hours', 1, 500, 'http'),
                ('a3', 'm4', 'h1', 'p1', now() - interval '1 hour', 1, 200, NULL),
                ('a4', 'm5', 'h1', 'p1', now() - interval '30 minutes', 1, 200, NULL)",
    ] {
        sqlx::query(sql).execute(&raw).await.unwrap();
    }
    let store = store(pool, &connect);
    let mut tx = store.manage().begin().await.unwrap();
    let scope = instance(&issuer(&store), &mut tx).await;

    let health = ManageCatalog::webhook_health(&mut tx, &scope, &p1(), DAY, 10)
        .await
        .unwrap();
    assert_eq!((health.live, health.disabled), (1, 1));
    assert_eq!(
        health.pending,
        CappedCount {
            value: 3,
            capped: false
        }
    );
    assert_eq!(
        health.succeeded,
        CappedCount {
            value: 2,
            capped: false
        }
    );
    assert_eq!(
        health.failed,
        CappedCount {
            value: 1,
            capped: false
        },
        "a1 is outside the window"
    );
    assert!(health.last_failure_at.is_some());

    let tight = ManageCatalog::webhook_health(&mut tx, &scope, &p1(), DAY, 2)
        .await
        .unwrap();
    assert_eq!(
        tight.pending,
        CappedCount {
            value: 2,
            capped: true
        }
    );
    assert!(
        tight.succeeded.capped && tight.failed.capped,
        "the window holds more"
    );

    let hour = ManageCatalog::webhook_health(&mut tx, &scope, &p1(), Duration::from_mins(45), 10)
        .await
        .unwrap();
    assert_eq!((hour.succeeded.value, hour.failed.value), (1, 0));
    assert_eq!(hour.last_failure_at, None);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_project_outside_the_scope_is_not_found(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let mut tx = store.manage().begin().await.unwrap();
    let scope = instance(&issuer(&store), &mut tx).await;
    let missing = ManageCatalog::member_counts(&mut tx, &scope, &p1()).await;
    assert!(
        matches!(missing, Err(StoreError::ProjectNotFound)),
        "{missing:?}"
    );
    let robots = ManageCatalog::robot_count(&mut tx, &scope, &p1()).await;
    assert!(
        matches!(robots, Err(StoreError::ProjectNotFound)),
        "{robots:?}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn storage_counts_claimed_originals_once_and_never_totals_a_sample(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    seed(&raw, 4, 0).await;
    for sql in [
        "INSERT INTO projects (project_id, organization_id, display_name) VALUES ('p2','default','P2')",
        "INSERT INTO asset_blobs (sha256, sha1, size, stored_at)
         SELECT sha256(g::text::bytea), substring(sha256(g::text::bytea) for 20),
                100 * g, CASE WHEN g <> 3 THEN now() END FROM generate_series(1,4) g",
        "INSERT INTO asset_claims (project_id, sha256)
         SELECT p.project_id, b.sha256 FROM asset_blobs b CROSS JOIN projects p
         WHERE p.project_id = 'p2' OR (p.project_id = 'p1' AND b.size < 400)",
    ] {
        sqlx::query(sql).execute(&raw).await.unwrap();
    }
    let store = store(pool, &connect);
    let mut tx = store.manage().begin().await.unwrap();
    let scope = instance(&issuer(&store), &mut tx).await;
    let exact = ManageCatalog::project_storage(&mut tx, &scope, &p1(), 2)
        .await
        .unwrap();
    assert_eq!(exact.datasets, 2);
    assert_eq!(
        exact.documents,
        CappedCount {
            value: 2,
            capped: true
        }
    );
    assert_eq!(
        exact.assets,
        CappedCount {
            value: 2,
            capped: false
        }
    );
    assert_eq!(exact.original_bytes, Some(300));
    let sampled = ManageCatalog::project_storage(&mut tx, &scope, &p1(), 1)
        .await
        .unwrap();
    assert!(sampled.assets.capped);
    assert_eq!(sampled.original_bytes, None);
}

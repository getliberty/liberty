//! M5 schema migrations (`0010`–`0012`): apply on an M2+ database and
//! enforce release schedules, addon dataset constraints, history retention
//! bounds, exact SQLSTATEs, and `ON DELETE CASCADE`.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use crate::fixture::{assert_sqlstate, migrate_without_m5};

/// Inserts a project and dataset for migration constraint checks, returning
/// the `dataset_id`.
async fn seed_dataset(conn: &mut PgConnection, project: &str, name: &str) -> i32 {
    sqlx::query(
        "INSERT INTO projects (project_id, organization_id, display_name)
         VALUES ($1, 'default', $1)
         ON CONFLICT (project_id) DO NOTHING",
    )
    .bind(project)
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO datasets (project_id, name, acl_mode, created_by)
         VALUES ($1, $2, 'public', 'u1')
         RETURNING dataset_id",
    )
    .bind(project)
    .bind(name)
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

/// Verifies `0010_release_schedules.sql`: defaults, checks, and unconditional index.
async fn check_release_schedules(conn: &mut PgConnection, ds_a: i32) {
    let index_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM pg_indexes
            WHERE schemaname = 'public'
              AND tablename = 'release_schedules'
              AND indexname = 'release_schedules_due'
              AND indexdef LIKE '%(publish_at, claimed_until)%'
              AND indexdef NOT LIKE '%WHERE%'
        )",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert!(
        index_exists,
        "release_schedules_due unconditional index missing"
    );
    let attempts: i32 = sqlx::query_scalar(
        "INSERT INTO release_schedules (dataset_id, release_id, publish_at, scheduled_by, release_rev)
         VALUES ($1, 'r1', now(), 'u1', 'rev1')
         RETURNING attempts",
    )
    .bind(ds_a)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(attempts, 0);
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO release_schedules (dataset_id, release_id, publish_at, scheduled_by, release_rev)
             VALUES ($1, '', now(), 'u1', 'rev1')",
        )
        .bind(ds_a)
        .execute(&mut *conn)
        .await,
        "23514",
        "empty release_id",
    );
    assert_sqlstate(
        sqlx::query(
            "INSERT INTO release_schedules (dataset_id, release_id, publish_at, scheduled_by, release_rev, attempts)
             VALUES ($1, 'r2', now(), 'u1', 'rev1', -1)",
        )
        .bind(ds_a)
        .execute(&mut *conn)
        .await,
        "23514",
        "negative attempts",
    );
}

/// Verifies `0011_dataset_addons.sql`: profile, non-self, same-project trigger
/// (INSERT and UPDATE), unique `(addon_for, profile)`, and FK SQLSTATEs.
async fn check_dataset_addons(
    conn: &mut PgConnection,
    ds_a: i32,
    ds_a_comments: i32,
    ds_a_second: i32,
    ds_b: i32,
) {
    let insert = "INSERT INTO dataset_addons (dataset_id, profile, addon_for) VALUES ($1, $2, $3)";
    sqlx::query(insert)
        .bind(ds_a_comments)
        .bind("comments")
        .bind(ds_a)
        .execute(&mut *conn)
        .await
        .unwrap();
    for (addon, profile, parent, code, reason) in [
        (
            ds_a_second,
            "comments",
            ds_a,
            "23505",
            "duplicate comments addon",
        ),
        (ds_b, "comments", ds_b, "23514", "self-addon"),
        (
            ds_b,
            "comments",
            ds_a_second,
            "23514",
            "cross-project insert",
        ),
        (ds_a_second, "unknown", ds_a, "23514", "unsupported profile"),
        (
            999_999,
            "comments",
            ds_b,
            "23503",
            "missing addon dataset id",
        ),
        (
            ds_a_second,
            "comments",
            999_999,
            "23503",
            "missing parent dataset id",
        ),
    ] {
        assert_sqlstate(
            sqlx::query(insert)
                .bind(addon)
                .bind(profile)
                .bind(parent)
                .execute(&mut *conn)
                .await,
            code,
            reason,
        );
    }
    assert_sqlstate(
        sqlx::query("UPDATE dataset_addons SET addon_for = $1 WHERE dataset_id = $2")
            .bind(ds_b)
            .bind(ds_a_comments)
            .execute(&mut *conn)
            .await,
        "23514",
        "cross-project UPDATE on dataset_addons",
    );
}

/// Verifies `0012_dataset_history.sql`: NULL, zero, positive, and negative rejection.
async fn check_dataset_history(conn: &mut PgConnection, ds_a: i32, ds_b: i32, ds_c: i32) {
    sqlx::query("INSERT INTO dataset_history (dataset_id, retention) VALUES ($1, NULL)")
        .bind(ds_a)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("INSERT INTO dataset_history (dataset_id, retention) VALUES ($1, interval '0')")
        .bind(ds_c)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dataset_history (dataset_id, retention) VALUES ($1, interval '90 days')",
    )
    .bind(ds_b)
    .execute(&mut *conn)
    .await
    .unwrap();
    assert_sqlstate(
        sqlx::query(
            "UPDATE dataset_history SET retention = interval '-1 second' WHERE dataset_id = $1",
        )
        .bind(ds_b)
        .execute(&mut *conn)
        .await,
        "23514",
        "negative history retention",
    );
}

/// Verifies `ON DELETE CASCADE` removes dependent rows in all three M5 tables.
async fn check_cascades(conn: &mut PgConnection, ds_a: i32) {
    sqlx::query("DELETE FROM datasets WHERE dataset_id = $1")
        .bind(ds_a)
        .execute(&mut *conn)
        .await
        .unwrap();
    for (table, column) in [
        ("release_schedules", "dataset_id"),
        ("dataset_addons", "addon_for"),
        ("dataset_history", "dataset_id"),
    ] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM public.{table} WHERE {column} = $1"
        )))
        .bind(ds_a)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(count, 0, "{table} row survived parent dataset delete");
    }
}

/// M5 migrations (`0010`–`0012`) apply cleanly onto an existing M2+ database,
/// create their tables and index, and enforce every constraint and cascade.
#[sqlx::test(migrations = false)]
async fn m5_migrations_apply_on_m2_database(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    migrate_without_m5(&mut conn).await;
    let ds_a = seed_dataset(&mut conn, "p1", "prod").await;
    let ds_a_comments = seed_dataset(&mut conn, "p1", "prod-comments").await;
    let ds_a_second = seed_dataset(&mut conn, "p1", "prod-comments-2").await;
    let ds_b = seed_dataset(&mut conn, "p2", "other").await;

    sqlx::migrate!("./migrations").run(&mut conn).await.unwrap();

    for table in ["release_schedules", "dataset_addons", "dataset_history"] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert!(exists, "table {table} missing");
    }

    check_release_schedules(&mut conn, ds_a).await;
    check_dataset_addons(&mut conn, ds_a, ds_a_comments, ds_a_second, ds_b).await;
    check_dataset_history(&mut conn, ds_a, ds_b, ds_a_second).await;
    check_cascades(&mut conn, ds_a).await;
    conn.close().await.unwrap();
}

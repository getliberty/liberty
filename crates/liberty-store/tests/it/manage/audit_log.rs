//! The management audit log (`0020_tenancy.sql`): append-only, opened only
//! by `liberty_sql.prune_audit_events` inside its own call.

use sqlx::PgPool;

/// Inserts an audit row dated `age_days` before now.
async fn audit_row(pool: &PgPool, age_days: i32) {
    sqlx::query(
        "INSERT INTO audit_events (at, actor_kind, actor_id, front_end, command, target, outcome)
         VALUES (now() - make_interval(days => $1), 'robot', 'r1', 'cli', 'cors.add',
                 'project:p1', 'applied')",
    )
    .bind(age_days)
    .execute(pool)
    .await
    .unwrap();
}

fn refused_by_the_append_only_trigger(result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>) {
    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("audit_events is append-only"),
        "{error}"
    );
}

async fn audit_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_events")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn audit_events_refuse_update_and_delete(pool: PgPool) {
    audit_row(&pool, 0).await;
    refused_by_the_append_only_trigger(
        sqlx::query("UPDATE audit_events SET command = 'x'")
            .execute(&pool)
            .await,
    );
    refused_by_the_append_only_trigger(
        sqlx::query("DELETE FROM audit_events").execute(&pool).await,
    );
    refused_by_the_append_only_trigger(sqlx::query("TRUNCATE audit_events").execute(&pool).await);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_session_setting_does_not_open_the_audit_log(pool: PgPool) {
    audit_row(&pool, 10).await;
    let mut conn = pool.acquire().await.unwrap();
    // A flag set for the session (not by the prune function, in its own
    // transaction) names another transaction by the time a DELETE runs.
    for flag in [
        "SELECT set_config('liberty.audit_prune', 'on', false)",
        "SELECT set_config('liberty.audit_prune',
                pg_current_xact_id()::text || ':infinity', false)",
    ] {
        sqlx::query(flag).execute(&mut *conn).await.unwrap();
        refused_by_the_append_only_trigger(
            sqlx::query("DELETE FROM audit_events")
                .execute(&mut *conn)
                .await,
        );
    }
    assert_eq!(audit_rows(&pool).await, 1);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn prune_deletes_only_rows_older_than_its_cutoff(pool: PgPool) {
    audit_row(&pool, 10).await;
    audit_row(&pool, 0).await;
    let pruned: i64 =
        sqlx::query_scalar("SELECT liberty_sql.prune_audit_events(now() - interval '1 day', 100)")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pruned, 1);
    assert_eq!(audit_rows(&pool).await, 1);
    // The flag does not outlive the prune: a later DELETE in the same
    // transaction is refused.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT liberty_sql.prune_audit_events(now() - interval '1 day', 100)")
        .execute(&mut *tx)
        .await
        .unwrap();
    refused_by_the_append_only_trigger(
        sqlx::query("DELETE FROM audit_events")
            .execute(&mut *tx)
            .await,
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn prune_deletes_the_oldest_rows_one_batch_at_a_time(pool: PgPool) {
    for age in [30, 20, 10] {
        audit_row(&pool, age).await;
    }
    let batch = |size: i32| {
        sqlx::query_scalar::<_, i64>(
            "SELECT liberty_sql.prune_audit_events(now() - interval '1 day', $1)",
        )
        .bind(size)
        .fetch_one(&pool)
    };
    assert_eq!(batch(2).await.unwrap(), 2);
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE at > now() - interval '15 days'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (audit_rows(&pool).await, left),
        (1, 1),
        "the oldest go first"
    );
    for refused in [0, -1] {
        let error = batch(refused).await.unwrap_err();
        assert!(error.to_string().contains("batch"), "{error}");
    }
    assert_eq!(audit_rows(&pool).await, 1);
}

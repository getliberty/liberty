//! A burst of blocked lookups during Studio startup must leave connections
//! for unrelated queries. Exercise the real session and custom grant paths.

use std::time::Duration;

use futures_util::future::join_all;
use http::StatusCode;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{CollabEnv, P1_HOST, QS_P1, WAIT};

#[sqlx::test]
async fn comment_lookups_preserve_the_query_reserve(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    check(
        pool,
        connect,
        "LOCK TABLE public.collaboration_stores IN ACCESS EXCLUSIVE MODE",
        &format!("/v2026-07-18/collaboration/comments/query?{QS_P1}&query=1"),
    )
    .await;
}

#[sqlx::test]
async fn membership_lookups_preserve_the_query_reserve(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    check(
        pool,
        connect,
        "LOCK TABLE public.memberships IN ACCESS EXCLUSIVE MODE",
        "/v2025-02-19/users/me",
    )
    .await;
}

#[sqlx::test]
async fn grant_lookups_preserve_the_query_reserve(pool: PgPoolOptions, connect: PgConnectOptions) {
    check(
        pool,
        connect,
        "LOCK TABLE public.roles IN ACCESS EXCLUSIVE MODE",
        "/v2025-02-19/data/query/d1?query=*",
    )
    .await;
}

async fn check(pool: PgPoolOptions, connect: PgConnectOptions, lock_sql: &'static str, path: &str) {
    // One query connection, one export connection, two reserve connections.
    let pool = pool
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(1));
    let env = CollabEnv::new(pool, &connect).await;
    env.create_role(
        "p1",
        "reader",
        r#"[{"filter":"true","permissions":["read"]}]"#,
    )
    .await;
    let token = env.create_session("alice", &[("p1", "reader")]).await;
    let admin = env.create_session("bob", &[("p1", "administrator")]).await;
    let read = || env.req("GET", P1_HOST, path, Some(&token), None);
    let probe = || {
        env.req(
            "GET",
            P1_HOST,
            "/v2025-02-19/data/query/d1?query=1",
            Some(&admin),
            None,
        )
    };
    // Warm both identities before blocking the later store lookup.
    let (status, body) = read().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(probe().await.0, StatusCode::OK);

    let mut lock = env.pool.begin().await.unwrap();
    sqlx::query(lock_sql).execute(&mut *lock).await.unwrap();
    let burst = join_all((0..6).map(|_| read()));
    let during = async {
        tokio::time::timeout(WAIT, async {
            loop {
                let pending: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_locks WHERE NOT granted AND database = \
                     (SELECT oid FROM pg_database WHERE datname = current_database()) \
                     AND pg_backend_pid() = ANY(pg_blocking_pids(pid))",
                )
                .fetch_one(&mut *lock)
                .await
                .unwrap();
                if pending >= 2 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let reply = probe().await;
        lock.rollback().await.unwrap();
        reply
    };
    let (replies, (status, body)) = tokio::join!(burst, during);
    assert_eq!(status, StatusCode::OK, "{body}");
    for (status, body) in replies {
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

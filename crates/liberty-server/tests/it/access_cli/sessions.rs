//! An operator revokes only the named account's sessions through the binary.

use super::{admin_fixture, admins, grant, run};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::process::Output;

fn revoke(url: &str, user: &str, confirm: &str) -> Output {
    run(
        url,
        &[
            "user",
            "revoke-sessions",
            "--user",
            user,
            "--confirm",
            confirm,
        ],
        None,
    )
}

async fn fixture(pool: PgPoolOptions, connect: PgConnectOptions) -> (String, sqlx::PgPool) {
    let (url, db) = admin_fixture(pool, connect).await;
    sqlx::query("INSERT INTO public.sessions (user_id, token_sha256, expires_at)
                 SELECT owner, sha256(int4send(n)), now() + interval '1 day'
                 FROM (VALUES (1, 'alice'), (2, 'alice'), (3, 'other'), (4, 'disabled')) AS s(n, owner)")
        .execute(&db).await.unwrap();
    (url, db)
}

async fn remaining(db: &sqlx::PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT user_id FROM public.sessions WHERE revoked_at IS NULL ORDER BY user_id",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn revoke_sessions_requires_confirmation_and_preserves_other_users_and_standing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (url, db) = fixture(pool, connect).await;
    assert!(grant(&url, "alice").status.success());
    assert!(!revoke(&url, "unknown", "unknown").status.success());
    assert!(!revoke(&url, "alice", "other").status.success());
    assert_eq!(
        remaining(&db).await,
        ["alice", "alice", "disabled", "other"]
    );

    for (user, expected) in [("alice", "2"), ("alice", "0"), ("disabled", "1")] {
        let reply = revoke(&url, user, user);
        assert!(reply.status.success(), "{reply:?}");
        assert_eq!(String::from_utf8(reply.stdout).unwrap().trim(), expected);
    }
    assert_eq!(remaining(&db).await, ["other"]);
    assert_eq!(admins(&db).await, ["alice"]);
    let events: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT target, change FROM public.audit_events
         WHERE actor_kind = 'local_operator' AND front_end = 'cli'
           AND command = 'user.revoke_sessions' AND outcome = 'applied' ORDER BY event_id",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(events.len(), 3);
    for ((user, change), (expected, count)) in
        events
            .into_iter()
            .zip([("alice", 2), ("alice", 0), ("disabled", 1)])
    {
        assert_eq!(user, expected);
        assert_eq!(
            change,
            serde_json::json!({"before":{"unrevokedSessions":count},"after":{"unrevokedSessions":0}})
        );
    }
}

#[sqlx::test(migrations = false)]
async fn failed_audit_preserves_sessions(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (url, db) = fixture(pool, connect).await;
    super::refuse_application(&db).await;
    let result = revoke(&url, "alice", "alice");
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("refuse_application"),
        "{result:?}"
    );
    assert_eq!(
        remaining(&db).await,
        ["alice", "alice", "disabled", "other"]
    );
}

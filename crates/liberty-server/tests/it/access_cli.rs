//! Integration tests for `liberty user` (M5 Task A2) and `liberty
//! member` (`members`), the quick start: `liberty admin bootstrap`,
//! `liberty org` and `liberty audit prune` (`bootstrap`), and the
//! webhook secret keys (`liberty key`, `keys`).

mod bootstrap;
mod keys;
mod members;
mod sessions;

use std::process::Output;

use liberty_auth::{Password, PasswordHash, Verified, verify_password};
use liberty_core::AuthLimits;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cli::harness::{prepare, run_with_input as run, url_of};

#[sqlx::test(migrations = false)]
async fn user_create_reads_password_from_stdin_and_rejects_password_flag(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);

    // `--password` CLI flag must be refused by clap.
    let bad = run(
        &url,
        &[
            "user",
            "create",
            "--email",
            "alice@example.test",
            "--name",
            "Alice",
            "--password",
            "nope",
        ],
        None,
    );
    assert!(!bad.status.success(), "CLI must reject --password flag");

    // Password passed on stdin succeeds; stdout is the user id, password never echoed.
    let secret = "my-secret-passphrase-99";
    let ok = run(
        &url,
        &[
            "user",
            "create",
            "--email",
            "alice@example.test",
            "--name",
            "Alice",
            "--id",
            "u-alice",
        ],
        Some(&format!("{secret}\n")),
    );
    assert!(ok.status.success(), "user creation failed: {}", ok.status);
    let stdout = std::str::from_utf8(&ok.stdout).unwrap();
    let stderr = std::str::from_utf8(&ok.stderr).unwrap();
    assert!(!stdout.contains(secret));
    assert_eq!(stdout.trim(), "u-alice");
    assert!(!stderr.contains(secret));

    let db = pool.connect_with(connect).await.unwrap();
    let (email, name, hash): (String, String, Option<String>) =
        sqlx::query_as("SELECT email, name, password_hash FROM public.users WHERE user_id = $1")
            .bind("u-alice")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(email, "alice@example.test");
    assert_eq!(name, "Alice");
    let phc = PasswordHash::new(hash.expect("password_hash stored")).unwrap();
    let verified =
        verify_password(&Password::new(secret).unwrap(), &phc, &AuthLimits::DEFAULT).unwrap();
    assert_eq!(verified, Verified::Match);
}

async fn admin_fixture(pool: PgPoolOptions, connect: PgConnectOptions) -> (String, sqlx::PgPool) {
    let url = url_of(&connect);
    prepare(&url, &["p1"]);
    let db = pool.connect_with(connect).await.unwrap();
    sqlx::query(
        "INSERT INTO public.users (user_id, name, email, disabled_at)
         VALUES ('alice', 'Alice', 'alice@example.test', NULL),
                ('other', 'Other', 'other@example.test', NULL),
                ('disabled', 'Disabled', 'disabled@example.test', now())",
    )
    .execute(&db)
    .await
    .unwrap();
    (url, db)
}

fn grant(url: &str, user: &str) -> Output {
    run(url, &["user", "grant-admin", "--user", user], None)
}

fn revoke(url: &str, user: &str, confirm: &str) -> Output {
    run(
        url,
        &["user", "revoke-admin", "--user", user, "--confirm", confirm],
        None,
    )
}

async fn admins(db: &sqlx::PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT principal_id FROM public.instance_admins ORDER BY principal_id")
        .fetch_all(db)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn explicit_human_admin_changes_are_isolated_and_audited(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (url, db) = admin_fixture(pool, connect).await;
    assert!(!grant(&url, "unknown").status.success());
    assert!(!grant(&url, "disabled").status.success());
    assert_eq!(admins(&db).await, Vec::<String>::new());
    let first = grant(&url, "alice");
    assert!(first.status.success(), "{first:?}");
    assert_eq!(first.stdout, b"");
    assert_eq!(admins(&db).await, ["alice"]);
    assert!(grant(&url, "other").status.success());
    assert!(!revoke(&url, "alice", "other").status.success());
    assert_eq!(admins(&db).await, ["alice", "other"]);
    let revoked = revoke(&url, "alice", "alice");
    assert!(revoked.status.success(), "{revoked:?}");
    assert_eq!(admins(&db).await, ["other"]);
    let grants: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM public.memberships) +
                (SELECT count(*) FROM public.organization_memberships)",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(grants, 0);
    let events: Vec<(String, String)> = sqlx::query_as(
        "SELECT command, target FROM public.audit_events
         WHERE actor_kind = 'local_operator' AND actor_id <> '' AND front_end = 'cli'
           AND outcome = 'applied' AND project_id IS NULL AND organization_id IS NULL
         ORDER BY event_id",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(
        events,
        [
            ("user.grant_admin".into(), "alice".into()),
            ("user.grant_admin".into(), "other".into()),
            ("user.revoke_admin".into(), "alice".into()),
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn human_admin_change_rolls_back_if_its_audit_cannot_be_recorded(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (url, db) = admin_fixture(pool, connect).await;
    refuse_application(&db).await;
    let result = grant(&url, "alice");
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("refuse_application"),
        "{result:?}"
    );
    assert_eq!(admins(&db).await, Vec::<String>::new());
}

#[sqlx::test(migrations = false)]
async fn concurrent_human_grants_record_the_true_previous_standing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (url, db) = admin_fixture(pool, connect).await;
    std::thread::scope(|scope| {
        let other = scope.spawn(|| grant(&url, "alice"));
        assert!(grant(&url, "alice").status.success());
        assert!(other.join().unwrap().status.success());
    });
    let changes: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT a.change FROM public.audit_events a
         JOIN public.instance_admins g ON a.target = g.principal_id AND a.actor_id = g.granted_by
         WHERE a.actor_id = $1 AND g.principal_kind = 'user' ORDER BY a.event_id",
    )
    .bind(format!("uid:{}", rustix::process::geteuid().as_raw()))
    .fetch_all(&db)
    .await
    .unwrap();
    let enabled = serde_json::json!({"instanceAdmin":true});
    assert_eq!(
        changes,
        [
            serde_json::json!({"before":{"instanceAdmin":false},"after":enabled}),
            serde_json::json!({"before":enabled,"after":enabled}),
        ]
    );
    sqlx::query("UPDATE public.users SET disabled_at = now() WHERE user_id = 'alice'")
        .execute(&db)
        .await
        .unwrap();
    assert!(revoke(&url, "alice", "alice").status.success());
    assert_eq!(admins(&db).await, Vec::<String>::new());
    assert!(grant(&url, "other").status.success());
}

async fn refuse_application(db: &sqlx::PgPool) {
    sqlx::query("ALTER TABLE public.audit_events ADD CONSTRAINT refuse_application CHECK (outcome <> 'applied')")
        .execute(db).await.unwrap();
}

//! Administrator invitation, explicit registration and name updates over
//! the actual Console listener. No project role confers these commands.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use http::StatusCode;
use liberty_store::PrincipalKind;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::harness::{Console, USER};
use super::Relay;

const ADDRESS: &str = "ann@example.test";

async fn issue(console: &Console) -> String {
    let reply = console
        .command("user.invite_admin", &json!({"input":{"email":ADDRESS}}))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["result"]["code"].as_str().unwrap().to_owned()
}

async fn register(console: &Console, email: &str, password: &str, code: &str) -> StatusCode {
    let request =
        json!({"email":email,"password":password,"invitationCode":code,"createAccount":true});
    console.send("auth/login", &request).await.status()
}

async fn assert_audit(console: &Console, code: &str) {
    let events: Vec<(String, String)> = sqlx::query_as(
        "SELECT command, change::text FROM audit_events WHERE command LIKE 'user.%' ORDER BY command"
    ).fetch_all(&console.raw).await.unwrap();
    let commands: Vec<_> = events.iter().map(|(command, _)| command.as_str()).collect();
    assert_eq!(
        commands,
        ["user.grant_admin", "user.invite_admin", "user.rename"]
    );
    for (_, change) in events {
        for secret in [ADDRESS, code, "Ann Smith"] {
            assert!(!change.contains(secret));
        }
    }
}

#[sqlx::test(migrations = false)]
async fn registration_requires_consent_and_a_valid_code_then_permits_audited_rename(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let relay = Arc::new(Relay::default());
    let console = Console::signed_in_with(pool, &connect, "viewer", |service| {
        service.with_invitation_mailer(relay.clone())
    })
    .await;
    let preview = json!({"input":{"email":ADDRESS},"dryRun":true});
    let plan = console.command("user.invite_admin", &preview).await;
    assert_eq!(plan.status, StatusCode::OK);
    assert!(!plan.body.to_string().contains(ADDRESS));
    assert_eq!(relay.0.load(Ordering::SeqCst), 0);
    let code = issue(&console).await;
    assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    let password = "a distinctly longer password";
    assert_eq!(
        console.accept(ADDRESS, &code).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        register(&console, "other@example.test", password, &code).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        register(&console, ADDRESS, "weak", &code).await,
        StatusCode::BAD_REQUEST
    );
    let users = console.store.access().users();
    assert!(users.find_by_email(ADDRESS).await.unwrap().is_none());
    assert_eq!(
        register(&console, ADDRESS, password, &code).await,
        StatusCode::NO_CONTENT
    );
    let account = users.find_by_email(ADDRESS).await.unwrap().unwrap();
    let admins = console.store.access().instance_admins();
    assert!(
        admins
            .is_admin(PrincipalKind::User, account.id.as_str())
            .await
            .unwrap()
    );
    assert_eq!(
        register(&console, ADDRESS, password, &code).await,
        StatusCode::UNAUTHORIZED
    );
    let rename = json!({"input":{"user":account.id,"name":"  Ann Smith  "}});
    let renamed = console.command("user.rename", &rename).await;
    assert_eq!(renamed.status, StatusCode::OK);
    assert_eq!(renamed.body["result"]["name"], "Ann Smith");
    let updated = users.find_by_email(ADDRESS).await.unwrap().unwrap();
    assert_eq!(updated.name, "Ann Smith");
    assert_eq!(updated.password_hash, account.password_hash);
    assert_audit(&console, &code).await;
}

#[sqlx::test(migrations = false)]
async fn existing_account_requires_original_password_and_cancel_invalidates_codes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    Console::account(&console.store, "ann", ADDRESS).await;
    let previous = issue(&console).await;
    let cancel = json!({"input":{"email":ADDRESS}});
    assert_eq!(
        console
            .command("user.cancel_admin_invite", &cancel)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        console.accept(ADDRESS, &previous).await.status(),
        StatusCode::BAD_REQUEST
    );
    let next = issue(&console).await;
    let admins = console.store.access().instance_admins();
    assert_eq!(
        register(&console, ADDRESS, "new replacement password", &next).await,
        StatusCode::UNAUTHORIZED
    );
    assert!(!admins.is_admin(PrincipalKind::User, "ann").await.unwrap());
    assert_eq!(
        console.accept(ADDRESS, &next).await.status(),
        StatusCode::NO_CONTENT
    );
    assert!(admins.is_admin(PrincipalKind::User, "ann").await.unwrap());
    assert_eq!(
        console.accept(ADDRESS, &next).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test(migrations = false)]
async fn project_admin_cannot_issue_cancel_or_rename_after_instance_revocation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let code = issue(&console).await;
    let admins = console.store.access().instance_admins();
    assert!(admins.revoke(PrincipalKind::User, USER).await.unwrap());
    for (command, input) in [
        ("user.invite_admin", json!({"email":ADDRESS})),
        ("user.cancel_admin_invite", json!({"email":ADDRESS})),
        ("user.rename", json!({"user":USER,"name":"Other"})),
    ] {
        let reply = console.command(command, &json!({"input":input})).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{command}");
    }
    assert_eq!(
        register(&console, ADDRESS, "a sufficiently long password", &code).await,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrations = false)]
async fn old_cookie_cannot_delegate_even_with_current_instance_standing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    sqlx::query(
        "UPDATE public.sessions SET created_at = now() - interval '1 hour' WHERE user_id = $1",
    )
    .bind(USER)
    .execute(&console.raw)
    .await
    .unwrap();
    let reply = console
        .command("user.invite_admin", &json!({"input":{"email":ADDRESS}}))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.body.to_string().contains("sign in again"));
    assert!(!reply.body.to_string().contains(ADDRESS));
}

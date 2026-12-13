//! Console writes: a dry run plans, a destructive apply waits for the
//! person's answer to the pipeline's question, a stale answer and a
//! conflict answer 409 with a code, and tenant refusals stay an empty 404.

mod admin;
use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;

fn create(email: &str) -> Value {
    json!({"input": {"project": "p1", "email": email, "role": "viewer"}})
}

fn revoke(id: &str, confirm: Option<&Value>) -> Value {
    let mut body = json!({"input": {"project": "p1", "invite": id}});
    if let Some(answer) = confirm {
        body["confirm"] = answer.clone();
    }
    body
}

/// The invitations of `p1`, as `<email> <status>`.
async fn stored(console: &Console) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT email || ' ' || CASE WHEN revoked_at IS NULL THEN 'pending' ELSE 'revoked' END
         FROM invitations WHERE project_id = 'p1' ORDER BY created_at",
    )
    .fetch_all(&console.raw)
    .await
    .unwrap()
}

/// Invites Ann and answers the invitation's id.
async fn invited(console: &Console) -> String {
    let created = console
        .command("invite.create", &create("ann@example.test"))
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let code = created.body["result"]["code"].as_str().unwrap();
    assert_eq!(code.len(), 64, "the code is answered once, here");
    let id = &created.body["result"]["invitation"]["id"];
    id.as_str().unwrap().to_owned()
}

/// Asks to revoke `id` without an answer: the question's answer.
async fn question(console: &Console, id: &str) -> Value {
    let asked = console.command("invite.revoke", &revoke(id, None)).await;
    assert_eq!(asked.status, StatusCode::CONFLICT, "{}", asked.body);
    let question = &asked.body["confirmation"];
    assert_eq!(question["command"], "invite.revoke");
    assert_eq!(question["subject"], id);
    assert_eq!(question["place"], "p1");
    json!({"subject": question["subject"], "identity": question["identity"]})
}

#[sqlx::test(migrations = false)]
async fn console_dry_run_plans_the_audit_row_and_writes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let mut body = create("ann@example.test");
    body["dryRun"] = json!(true);
    let planned = console.command("invite.create", &body).await;
    assert_eq!(planned.status, StatusCode::OK, "{}", planned.body);
    let plan = &planned.body["plan"];
    assert_eq!(plan["command"], "invite.create");
    assert_eq!(plan["outcome"], "applied");
    assert!(planned.body.get("result").is_none());
    assert!(!planned.body.to_string().contains("ann@"), "ids only");
    assert_eq!(stored(&console).await, Vec::<String>::new());
    let id = invited(&console).await;
    let mut dry = revoke(&id, None);
    dry["dryRun"] = json!(true);
    let planned = console.command("invite.revoke", &dry).await;
    assert_eq!(planned.status, StatusCode::OK, "no question for a plan");
    assert_eq!(planned.body["plan"]["target"], id.as_str());
    assert_eq!(stored(&console).await, ["ann@example.test pending"]);
}

#[sqlx::test(migrations = false)]
async fn console_revoke_runs_after_the_confirmation_round_trip(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let id = invited(&console).await;
    let answer = question(&console, &id).await;
    assert_eq!(stored(&console).await, ["ann@example.test pending"]);
    let mut wrong = answer.clone();
    wrong["subject"] = json!("another");
    let mistyped = console
        .command("invite.revoke", &revoke(&id, Some(&wrong)))
        .await;
    assert_eq!(mistyped.status, StatusCode::CONFLICT, "asked again");
    assert!(mistyped.body["confirmation"].is_object());
    let revoked = console
        .command("invite.revoke", &revoke(&id, Some(&answer)))
        .await;
    assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.body);
    assert_eq!(revoked.body, json!({"result": null}));
    assert_eq!(stored(&console).await, ["ann@example.test revoked"]);
    let replay = console
        .command("invite.revoke", &revoke(&id, Some(&answer)))
        .await;
    assert_eq!(replay.status, StatusCode::NOT_FOUND);
    assert_eq!(replay.body, Value::Null);
}

#[sqlx::test(migrations = false)]
async fn console_stale_confirmation_answers_409_and_deletes_nothing(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let id = invited(&console).await;
    let answer = question(&console, &id).await;
    // Another row under the same id, as if revoked and created again.
    sqlx::query("UPDATE invitations SET created_at = created_at + interval '1 second'")
        .execute(&console.raw)
        .await
        .unwrap();
    let stale = console
        .command("invite.revoke", &revoke(&id, Some(&answer)))
        .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.body["code"], "confirmationStale");
    assert!(stale.body["message"].as_str().unwrap().contains(&id));
    assert_eq!(stored(&console).await, ["ann@example.test pending"]);
}

#[sqlx::test(migrations = false)]
async fn console_write_refusals_map_to_statuses(pool: PgPoolOptions, connect: PgConnectOptions) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    invited(&console).await;
    let duplicate = console
        .command("invite.create", &create("ann@example.test"))
        .await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);
    assert_eq!(duplicate.body["code"], "conflict");
    let mut foreign = create("bob@example.test");
    foreign["input"]["project"] = json!("elsewhere");
    let hidden = console.command("invite.create", &foreign).await;
    assert_eq!(
        (hidden.status, hidden.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    let mut answered = create("bob@example.test");
    answered["confirm"] = json!({"subject": "x", "identity": "key:1"});
    let misplaced = console.command("invite.create", &answered).await;
    assert_eq!(
        misplaced.status,
        StatusCode::BAD_REQUEST,
        "only a deletion asks"
    );
    let bare = json!({"project": "p1", "email": "bob@example.test", "role": "viewer"});
    let unwrapped = console.command("invite.create", &bare).await;
    assert_eq!(unwrapped.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(stored(&console).await, ["ann@example.test pending"]);
}

#[sqlx::test(migrations = false)]
async fn console_admin_standing_grants_no_project_write(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // An instance administrator who only views p1 holds no invite grant.
    let console = Console::signed_in(pool, &connect, "viewer").await;
    let denied = console
        .command("invite.create", &create("ann@example.test"))
        .await;
    assert_eq!(
        (denied.status, denied.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    assert_eq!(stored(&console).await, Vec::<String>::new());
}

#[derive(Default)]
struct Relay(std::sync::atomic::AtomicUsize);

impl liberty_manage::invites::InvitationMailer for Relay {
    fn send_admin<'a>(
        &'a self,
        invitation: &'a liberty_manage::instance::AdminIssued,
    ) -> futures_util::future::BoxFuture<'a, liberty_manage::invites::Delivery> {
        Box::pin(async move {
            assert!(invitation.code.expose().starts_with("admin-"));
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            liberty_manage::invites::Delivery::Sent
        })
    }

    fn send<'a>(
        &'a self,
        invitation: &'a liberty_manage::invites::Issued,
    ) -> futures_util::future::BoxFuture<'a, liberty_manage::invites::Delivery> {
        use liberty_manage::invites::Delivery;
        Box::pin(async move {
            assert_eq!(invitation.invitation.email, "ann@example.test");
            assert_eq!(invitation.code.expose().len(), 64);
            match self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => Delivery::Failed,
                1 => Delivery::Sent,
                _ => panic!("duplicate message"),
            }
        })
    }
}

#[sqlx::test(migrations = false)]
async fn console_emails_only_committed_codes_and_accepts_once_for_the_invited_account(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in_with(pool, &connect, "administrator", |service| {
        service.with_invitation_mailer(std::sync::Arc::new(Relay::default()))
    })
    .await;
    let email = "ann@example.test";
    let mut preview = create(email);
    preview["dryRun"] = json!(true);
    let planned = console.command("invite.create", &preview).await;
    assert_eq!(planned.status, StatusCode::OK);
    let created = console.command("invite.create", &create(email)).await;
    let issued = &created.body["result"];
    assert_eq!(issued["delivery"], "failed");
    assert_eq!(stored(&console).await, ["ann@example.test pending"]);
    let reissue = json!({"input": {"project":"p1","invite": issued["invitation"]["id"]}});
    let sent = console.command("invite.reissue", &reissue).await;
    assert_eq!(sent.body["result"]["delivery"], "sent");
    let code = sent.body["result"]["code"].as_str().unwrap();
    Console::account(&console.store, "ann", email).await;
    for (recipient, invalid) in [
        ("operator@example.com", code),
        (email, issued["code"].as_str().unwrap()),
    ] {
        let refused = console.accept(recipient, invalid).await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert!(refused.headers().get("set-cookie").is_none());
    }
    let joined = console.accept(email, code).await;
    assert_eq!(joined.status(), StatusCode::NO_CONTENT);
    assert!(joined.headers().contains_key("set-cookie"));
    let replay = console.accept(email, code).await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert!(!replay.headers().contains_key("set-cookie"));
}

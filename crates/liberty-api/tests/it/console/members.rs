//! A member change made in the console, as the data plane sees it: once
//! the node revalidates its project access generations (the server does
//! every `AuthLimits::access_revalidate`; here the test does it), the next
//! request of the member's existing session runs with the new role, or
//! with none after a removal, with no clock moved past the session cache's
//! time to live; and an open listener of a demoted or removed member
//! closes without an event, so the client reconnects with its new access:
//! a removed member's session is a stranger to the project, served as an
//! anonymous caller (decision `2026-12-18-session-admission-fix`).
//! Human review: auth (session cache, revocation).

use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use liberty_auth::{AccessGenerations, SessionAuthenticator};
use liberty_core::AuthLimits;
use liberty_testkit::{TestServer, TestStream, builder_with_store, spawn_server};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;
use crate::data::lake::HOST;
use crate::grants_write::fixture::session_for;

const MUTATE: &str = "/v2025-02-19/data/mutate/d1";
pub(super) const LISTEN: &str = "/v2025-02-19/data/listen/d1?query=*";
/// Longer than any event of these tests needs.
const WAIT: Duration = Duration::from_secs(5);

/// Creates draft `id` as the holder of `token`: the answer's status.
pub(super) async fn write(server: &TestServer, token: &str, id: &str) -> StatusCode {
    create(server, token, &format!("drafts.{id}")).await
}

/// Creates document `id` as the holder of `token`: the answer's status.
async fn create(server: &TestServer, token: &str, id: &str) -> StatusCode {
    let bearer = format!("Bearer {token}");
    let body = json!({"mutations": [{"create": {"_id": id, "_type": "post"}}]});
    let headers = [("authorization", bearer.as_str())];
    let answer = server
        .send("POST", HOST, MUTATE, &headers, body.to_string())
        .await;
    answer.status
}

fn input(user: &str, role: Option<&str>) -> Value {
    match role {
        Some(role) => json!({"input": {"project": "p1", "user": user, "role": role}}),
        None => json!({"input": {"project": "p1", "user": user}}),
    }
}

/// A server over the console's store whose session cache follows the
/// returned access generations (as `serve` wires it). The test revalidates
/// itself: no worker runs, so the trust window (two periods plus the pass
/// budget) is made longer than any test with the budget.
pub(super) async fn server(console: &Console) -> (TestServer, AccessGenerations) {
    let limits = AuthLimits {
        access_pass_budget: Duration::from_secs(60),
        ..AuthLimits::DEFAULT
    };
    let generations = AccessGenerations::new(console.store.catalog().clone(), &limits);
    let sessions = SessionAuthenticator::new(console.store.clone(), &limits)
        .with_generations(generations.clone());
    let state = builder_with_store(console.store.clone())
        .auth(Arc::new(sessions))
        .build()
        .unwrap();
    (spawn_server(state).await, generations)
}

/// Removes `user` from `p1` through the console, confirming it.
async fn remove(console: &Console, user: &str) {
    let asked = console.command("member.remove", &input(user, None)).await;
    assert_eq!(asked.status, StatusCode::CONFLICT, "{}", asked.body);
    let question = &asked.body["confirmation"];
    assert_eq!(question["subject"], user);
    let mut confirmed = input(user, None);
    confirmed["confirm"] = json!({"subject": user, "identity": question["identity"]});
    let removed = console.command("member.remove", &confirmed).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
}

/// The next named event of `stream`, skipping keep-alives; `None` at its
/// end. Panics when neither comes within [`WAIT`].
pub(super) async fn next(stream: &mut TestStream) -> Option<(String, Value)> {
    let named = tokio::time::timeout(WAIT, named(stream)).await;
    named.expect("an event or the end within the wait")
}

async fn named(stream: &mut TestStream) -> Option<(String, Value)> {
    loop {
        let block = stream.next_event(WAIT).await?;
        let name = block.lines().find_map(|line| line.strip_prefix("event: "));
        let data = block.lines().find_map(|line| line.strip_prefix("data: "));
        if let Some(name) = name {
            let data = data.map_or(Value::Null, |data| serde_json::from_str(data).unwrap());
            return Some((name.to_owned(), data));
        }
    }
}

/// A listener of `token`'s holder, past its welcome.
pub(super) async fn listen(server: &TestServer, token: &str) -> TestStream {
    let bearer = format!("Bearer {token}");
    let mut stream = server
        .open_stream(HOST, LISTEN, &[("authorization", bearer.as_str())])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    assert_eq!(next(&mut stream).await.unwrap().0, "welcome");
    stream
}

#[sqlx::test(migrations = false)]
async fn a_demoted_or_removed_editor_loses_writes_at_the_next_revalidation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let token = session_for(&console.store, "u-ed", "editor").await;
    let (server, generations) = server(&console).await;
    assert_eq!(write(&server, &token, "a").await, StatusCode::OK);

    let demoted = console
        .command("member.set_role", &input("u-ed", Some("viewer")))
        .await;
    assert_eq!(demoted.status, StatusCode::OK, "{}", demoted.body);
    assert_eq!(demoted.body["result"]["roleName"], "viewer");
    // Until this node revalidates, the cached lookup answers (the bound)…
    assert_eq!(write(&server, &token, "b").await, StatusCode::OK);
    // …and the next request after it runs with the viewer role.
    generations.revalidate().await.unwrap();
    assert_eq!(write(&server, &token, "c").await, StatusCode::FORBIDDEN);

    // Removed, the session's user holds no role in the project: refused as
    // a signed-in caller without access (owner decisions F6).
    remove(&console, "u-ed").await;
    generations.revalidate().await.unwrap();
    assert_eq!(write(&server, &token, "d").await, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrations = false)]
async fn open_listeners_end_when_their_member_is_demoted_or_removed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let editor = session_for(&console.store, "u-ed", "editor").await;
    let viewer = session_for(&console.store, "u-vi", "viewer").await;
    let writer = session_for(&console.store, "u-wr", "editor").await;
    let (server, generations) = server(&console).await;
    let mut demoted = listen(&server, &editor).await;
    let mut removed = listen(&server, &viewer).await;

    let changed = console
        .command("member.set_role", &input("u-ed", Some("viewer")))
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    generations.revalidate().await.unwrap();
    // A changed role closes the stream without an event: the client
    // reconnects and resumes with its new access.
    assert_eq!(next(&mut demoted).await, None, "closed to reconnect");
    // A removed member's session stays signed in with no role in the
    // project (owner decisions F6): its access changed, so the stream
    // closes as for a changed role, and the reconnect is a stranger's,
    // served as anonymous: no draft, the public dataset's published
    // documents.
    remove(&console, "u-vi").await;
    generations.revalidate().await.unwrap();
    assert_eq!(next(&mut removed).await, None, "closed to reconnect");
    let mut stranger = listen(&server, &viewer).await;
    assert_eq!(write(&server, &writer, "unseen").await, StatusCode::OK);
    assert_eq!(create(&server, &writer, "seen").await, StatusCode::OK);
    let (event, data) = next(&mut stranger).await.expect("an event");
    assert_eq!(
        (event.as_str(), &data["documentId"]),
        ("mutation", &json!("seen")),
        "the draft is never delivered: {data}"
    );
}

#[sqlx::test(migrations = false)]
async fn console_member_changes_keep_the_last_administrator_as_a_conflict(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let own = console
        .command("member.set_role", &input("operator", Some("viewer")))
        .await;
    assert_eq!(own.status, StatusCode::CONFLICT, "{}", own.body);
    assert_eq!(own.body["code"], "conflict");
    let message = own.body["message"].as_str().unwrap();
    assert!(message.contains("last administrator"), "{message}");
    let foreign = console
        .command(
            "member.set_role",
            &json!({"input": {"project": "elsewhere", "user": "operator", "role": "viewer"}}),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, Value::Null, "an empty 404");
}

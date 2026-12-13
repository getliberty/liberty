//! A robot token's listener over the real token table ends when the token
//! stops proving its identity: rotated (on any node; here straight in the
//! table) once the node revalidates its access generations, or past its
//! `expires_at` with nothing else happening. Either way it gets one
//! `channelError` with the 401 a reconnect would get, then the end
//! (decision 2026-12-18-revocation-gaps). Human review: auth (revocation).

use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use liberty_auth::{AccessGenerations, RobotToken, TokenAuthenticator};
use liberty_core::{AuthLimits, ProjectId, RobotId, Timestamp};
use liberty_store::{NewRobot, RobotResourceKind, Store};
use liberty_testkit::{TestServer, TestStream, seed_robot_token};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::OffsetDateTime;

use super::lake::{HOST, server_with, store};
use super::listen::parse;

const LISTEN: &str = "/v2025-02-19/data/listen/d1?query=*";

/// Longer than any event of these tests needs.
const WAIT: Duration = Duration::from_secs(10);

/// The test revalidates itself (the server's worker is not part of the
/// test server), so the trust window (two periods plus the pass budget) is
/// made longer than any test with the budget.
const LIMITS: AuthLimits = AuthLimits {
    access_pass_budget: Duration::from_secs(60),
    ..AuthLimits::DEFAULT
};

/// A server whose robot tokens are read from `store`'s table and cached by
/// the returned access generations, as `liberty serve` wires them.
async fn robot_server(store: &Store) -> (TestServer, AccessGenerations) {
    let generations = AccessGenerations::new(store.catalog().clone(), &LIMITS);
    let tokens = TokenAuthenticator::new(store.catalog().clone(), &LIMITS)
        .with_generations(generations.clone());
    let server = server_with(store.clone(), |state| state.auth(Arc::new(tokens))).await;
    (server, generations)
}

/// The next named event of `stream`, past keep-alives; `None` at its end.
async fn next(stream: &mut TestStream) -> Option<(String, Value)> {
    let named = async {
        loop {
            let block = stream.next_event(WAIT).await?;
            if !block.starts_with(':') {
                return Some(parse(&block));
            }
        }
    };
    tokio::time::timeout(WAIT, named)
        .await
        .expect("an event or the end within the wait")
}

/// A listener of `token`'s holder, past its welcome.
async fn listen(server: &TestServer, token: &RobotToken) -> TestStream {
    let bearer = format!("Bearer {}", token.expose());
    let mut stream = server
        .open_stream(HOST, LISTEN, &[("authorization", bearer.as_str())])
        .await;
    assert_eq!(stream.status, StatusCode::OK);
    assert_eq!(next(&mut stream).await.unwrap().0, "welcome");
    stream
}

/// `stream` ends with one `channelError` 401, then nothing.
async fn ends_refused(stream: &mut TestStream) {
    let (name, data) = next(stream).await.expect("a last event");
    assert_eq!(name, "channelError", "{data}");
    assert_eq!(data["statusCode"], 401, "{data}");
    assert_eq!(next(stream).await, None, "then the end");
}

#[sqlx::test]
async fn a_rotated_robot_token_ends_its_listener_at_the_next_revalidation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let p1: ProjectId = "p1".parse().unwrap();
    let (robot, token) = seed_robot_token(&store, &p1, "viewer", "ci").await;
    let (server, generations) = robot_server(&store).await;
    let mut stream = listen(&server, &token).await;

    let rotated = RobotToken::generate();
    let robots = store.access().robots();
    assert!(
        robots
            .rotate_digest(&robot, &rotated.sha256())
            .await
            .unwrap()
    );
    assert!(generations.revalidate().await.unwrap().moved > 0);
    ends_refused(&mut stream).await;
    // The new token listens.
    listen(&server, &rotated).await;
}

#[sqlx::test]
async fn a_listener_ends_when_its_robot_token_expires(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect, &[]).await;
    let token = RobotToken::generate();
    let id: RobotId = "r-expiring".parse().unwrap();
    let soon = OffsetDateTime::now_utc() + Duration::from_secs(2);
    let robot = NewRobot {
        id: &id,
        label: "expiring",
        token_sha256: &token.sha256(),
        created_by: "test",
        expires_at: Some(Timestamp::try_from(soon).unwrap()),
        managed_by_kind: RobotResourceKind::Project,
        managed_by_id: "p1",
    };
    store.access().robots().create(robot).await.unwrap();
    let viewer = (RobotResourceKind::Project, "p1", &["viewer"][..]);
    store
        .access()
        .robot_memberships()
        .upsert(&id, viewer.0, viewer.1, viewer.2)
        .await
        .unwrap();
    let (server, _generations) = robot_server(&store).await;
    let mut stream = listen(&server, &token).await;
    // No revalidation, no change: the expiry alone ends it.
    ends_refused(&mut stream).await;
    assert!(OffsetDateTime::now_utc() >= soon, "not before its expiry");
}

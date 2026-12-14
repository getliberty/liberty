//! Retries keep the message's key; giving up records every attempt; the
//! delivery log reads them back (`hook.messages`, `hook.attempts`,
//! `hook.attempt`).

use http::StatusCode;
use liberty_manage::hooks::{Attempt, Attempts, Messages};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::*;
use super::receiver::{Receiver, Reply};

#[sqlx::test(migrations = false)]
async fn idempotency_key_stable_across_retries(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(vec![Reply::status(StatusCode::INTERNAL_SERVER_ERROR)]).await;
    let hook = lake.hook(json!({"url": receiver.url("/in")})).await;
    lake.commit("t1", create("a", "post", "Hello")).await;
    let mut node = lake.workers();
    node.until(|| receiver.received().len() == 2).await;
    let received = receiver.received();
    assert_eq!(
        received[0].header("idempotency-key"),
        received[1].header("idempotency-key")
    );
    assert_eq!(received[0].body, received[1].body);
    assert_eq!(messages(&lake, &hook).await, [("success".to_owned(), 1)]);

    let log = lake
        .run(Messages {
            project: "p1".parse().expect("p"),
            hook: hook.clone(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(log.len(), 1);
    assert_eq!(
        (log[0].status.as_str(), log[0].failure_count),
        ("success", 1)
    );
    assert_eq!(log[0].id, received[0].header("idempotency-key"));
    let attempts = lake
        .run(Attempts {
            project: "p1".parse().expect("p"),
            hook,
            message: None,
            state: None,
            offset: None,
            limit: None,
        })
        .await;
    let seen: Vec<_> = attempts
        .iter()
        .map(|a| {
            (
                a.result_code,
                a.failure_reason.as_deref(),
                a.message == log[0].id,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [(Some(200), None, true), (Some(500), Some("http"), true)]
    );
}

#[sqlx::test(migrations = false)]
async fn delivery_gives_up_after_its_retries_and_records_each_attempt(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let failing = vec![Reply::status(StatusCode::SERVICE_UNAVAILABLE); 5];
    let receiver = Receiver::start(failing).await;
    let hook = lake.hook(json!({"url": receiver.url("/in")})).await;
    lake.commit("t1", create("a", "post", "Hello")).await;
    let mut node = lake.workers();
    node.until_all(&lake, &hook, "failure").await;
    for _ in 0..3 {
        node.pass().await;
    }
    settle().await;
    assert_eq!(receiver.received().len(), 3, "one attempt and two retries");
    assert_eq!(messages(&lake, &hook).await, [("failure".to_owned(), 3)]);
    let attempts = lake
        .run(Attempts {
            project: "p1".parse().expect("p"),
            hook,
            message: None,
            state: None,
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(attempts.len(), 3);
    assert!(attempts.iter().all(|a| a.result_code == Some(503)));
    assert_eq!(attempts[0].result_body.as_deref(), Some("received"));
    assert_eq!(attempts[0].failure_reason.as_deref(), Some("http"));
    // `hooks attempt <id>` reads transaction webhooks' attempts only: a
    // document hook's attempt is not found, as on the reference.
    let one = lake
        .try_run(Attempt {
            project: "p1".parse().expect("p"),
            attempt: attempts[0].id.clone(),
        })
        .await;
    assert!(
        matches!(one, Err(liberty_manage::Error::NotFound(_))),
        "{one:?}"
    );
}

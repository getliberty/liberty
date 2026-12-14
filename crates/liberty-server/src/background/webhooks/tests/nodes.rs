//! Several workers and writers over one database: a restart resumes where
//! the last node left off, two nodes deliver each message once, and a
//! hook's messages arrive in log order even across a retry; and the races
//! between them: a hook created while transactions commit, a `*` hook's
//! queues across datasets, and a cursor two nodes reach at once.

use std::collections::HashSet;
use std::time::Duration;

use http::StatusCode;
use liberty_manage::hooks::Create;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::super::PeriodicTask as _;
use super::harness::*;
use super::receiver::{Receiver, Reply};

/// The idempotency keys received, and the documents.
fn keys_and_documents(receiver: &Receiver) -> (HashSet<String>, Vec<String>) {
    let received = receiver.received();
    let keys = received
        .iter()
        .map(|r| r.header("idempotency-key").to_owned())
        .collect();
    let mut documents: Vec<String> = received
        .iter()
        .map(|r| r.header("sanity-document-id").to_owned())
        .collect();
    documents.sort();
    (keys, documents)
}

#[sqlx::test(migrations = false)]
async fn a_restart_resumes_without_duplicates(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    let hook = lake.hook(json!({"url": receiver.url("/in")})).await;
    lake.commit("t1", create("a", "post", "A")).await;
    let mut first = lake.workers();
    first.until(|| receiver.received().len() == 1).await;
    // Enqueued, then the node stops before sending.
    lake.commit("t2", create("b", "post", "B")).await;
    first.enqueue.tick().await.expect("enqueue");
    drop(first);

    lake.commit("t3", create("c", "post", "C")).await;
    let mut second = lake.workers();
    second.until(|| receiver.received().len() == 3).await;
    for _ in 0..3 {
        second.pass().await;
    }
    settle().await;
    let (keys, documents) = keys_and_documents(&receiver);
    assert_eq!(documents, ["a", "b", "c"]);
    assert_eq!(keys.len(), 3);
    delivered(&lake, &hook, 3).await;
}

#[sqlx::test(migrations = false)]
async fn two_nodes_deliver_each_message_once(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    let hook = lake.hook(json!({"url": receiver.url("/in")})).await;
    let ids = ["a", "b", "c", "d", "e", "f"];
    for (n, id) in ids.iter().enumerate() {
        lake.commit(&format!("t{n}"), create(id, "post", id)).await;
    }
    let (mut one, mut two) = (lake.workers(), lake.workers());
    for _ in 0..500 {
        tokio::join!(one.pass(), two.pass());
        if receiver.received().len() >= ids.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for _ in 0..3 {
        tokio::join!(one.pass(), two.pass());
    }
    settle().await;
    let (keys, documents) = keys_and_documents(&receiver);
    assert_eq!(documents, ids);
    assert_eq!(keys.len(), ids.len());
    delivered(&lake, &hook, ids.len()).await;
}

#[sqlx::test(migrations = false)]
async fn a_hook_receives_its_messages_in_log_order(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(vec![Reply::status(StatusCode::BAD_GATEWAY)]).await;
    let hook = lake
        .hook(json!({"url": receiver.url("/in"), "rule": {"on": ["create", "update"], "projection": "{title}"}}))
        .await;
    lake.commit("t0", create("a", "post", "v0")).await;
    for n in 1..4 {
        let patch = json!([{"patch": {"id": "a", "set": {"title": format!("v{n}")}}}]);
        lake.commit(&format!("t{n}"), patch).await;
    }
    let (mut one, mut two) = (lake.workers(), lake.workers());
    for _ in 0..500 {
        tokio::join!(one.pass(), two.pass());
        if receiver.received().len() >= 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let titles: Vec<_> = receiver
        .received()
        .iter()
        .map(|r| r.json()["title"].clone())
        .collect();
    assert_eq!(
        titles,
        ["v0", "v0", "v1", "v2", "v3"],
        "the failed head first"
    );
    delivered(&lake, &hook, 4).await;
}

/// The documents of `hook`'s messages, in queue order.
async fn documents(lake: &Lake, hook: &liberty_core::WebhookId) -> Vec<String> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT document_id FROM webhook_messages WHERE webhook_id = $1 ORDER BY queue_seq",
    )
    .bind(hook.as_str())
    .fetch_all(&lake.raw)
    .await
    .expect("documents");
    rows.into_iter().map(|(id,)| id).collect()
}

/// Every transaction committed at or after a hook's `created_at` fires it,
/// even when the hook's create was still open (resolving its host) while
/// a pass moved the cursor past those transactions.
#[sqlx::test(migrations = false)]
async fn a_hook_fires_for_every_transaction_after_its_creation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&["8.8.8.8".parse().expect("address")]);
    lake.hook(json!({"name": "first", "url": "http://hooks.test/a"}))
        .await;
    // That create's lookup left its notification: taken here.
    lake.resolver.entered.notified().await;
    let mut node = lake.workers();
    lake.commit("t0", create("z", "post", "Z")).await;
    node.enqueue.tick().await.expect("enqueue");

    let held = lake.resolver.gate.write().await;
    let body = json!({
        "project": "p1", "name": "second", "dataset": "d1", "url": "http://hooks.test/b",
        "api_version": "v2021-03-25", "rule": {"on": ["create", "update", "delete"]},
    });
    let command: Create = serde_json::from_value(body).expect("a create input");
    let meanwhile = async {
        lake.resolver.entered.notified().await;
        lake.commit("ta", create("a", "post", "A")).await;
        node.enqueue.tick().await.expect("enqueue");
        drop(held);
    };
    let (created, ()) = tokio::join!(lake.try_run(command), meanwhile);
    let liberty_manage::Outcome::Applied(made) = created.expect("created") else {
        panic!("planned, not applied")
    };
    let second = made.hook.id;
    lake.commit("tb", create("b", "post", "B")).await;
    node.enqueue.tick().await.expect("enqueue");

    let (a_after,): (bool,) = sqlx::query_as(
        "SELECT (SELECT committed_at FROM txn_index WHERE txn_id = 'ta')
             >= (SELECT created_at FROM webhooks WHERE webhook_id = $1)",
    )
    .bind(second.as_str())
    .fetch_one(&lake.raw)
    .await
    .expect("times");
    let expected: &[&str] = if a_after { &["a", "b"] } else { &["b"] };
    assert_eq!(documents(&lake, &second).await, expected);
}

/// A `*` hook's message enqueued late from another dataset (a lower
/// `queue_seq`) is not claimed while the hook has a request in flight.
#[sqlx::test(migrations = false)]
async fn a_hook_never_has_two_requests_in_flight(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&["8.8.8.8".parse().expect("address")]);
    let hook = lake
        .hook(json!({"name": "all", "url": "http://hooks.test/a", "dataset": "*"}))
        .await;
    let mut node = lake.workers();
    lake.commit("t1", create("a", "post", "A")).await;
    lake.commit("t2", create("b", "post", "B")).await;
    node.enqueue.tick().await.expect("enqueue");
    // The later message is in flight on another node.
    lake.execute(
        "UPDATE webhook_messages SET status = 'sending', lease_token = 'other',
           lease_until = now() + interval '1 hour'
         WHERE webhook_id = $1 AND document_id = 'b'",
        &hook,
    )
    .await;
    let outbox = lake.store.webhook_outbox();
    let claimed = outbox
        .claim("this", 16, Duration::from_secs(60))
        .await
        .expect("claim");
    assert!(claimed.is_empty(), "{claimed:?}");
}

/// A node that finds another creating a dataset's cursor skips the
/// dataset instead of waiting for that node's pass to end.
#[sqlx::test(migrations = false)]
async fn a_cursor_another_node_creates_is_skipped_not_awaited(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&["8.8.8.8".parse().expect("address")]);
    lake.hook(json!({"name": "first", "url": "http://hooks.test/a"}))
        .await;
    let (one, two) = (lake.store.webhook_outbox(), lake.store.webhook_outbox());
    let lookback = limits().cursor_lookback;
    let held = one.lock_cursor(&lake.ds, lookback).await.expect("lock");
    assert!(held.is_some(), "the first node holds the new cursor");
    let other = tokio::time::timeout(Duration::from_secs(5), two.lock_cursor(&lake.ds, lookback))
        .await
        .expect("the second node does not wait")
        .expect("lock");
    assert!(other.is_none(), "{other:?}");
}

/// An update resolves its URL before it locks the hook: a slow lookup
/// holds no row lock another writer or a delivery worker would wait on.
#[sqlx::test(migrations = false)]
async fn an_update_holds_no_hook_lock_while_its_host_resolves(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&["8.8.8.8".parse().expect("address")]);
    let hook = lake
        .hook(json!({"name": "first", "url": "http://hooks.test/a"}))
        .await;
    lake.resolver.entered.notified().await;
    let held = lake.resolver.gate.write().await;
    let update: liberty_manage::hooks::Update = serde_json::from_value(json!({
        "project": "p1", "hook": hook.as_str(), "url": "http://hooks.test/b",
    }))
    .expect("an update input");
    let meanwhile = async {
        lake.resolver.entered.notified().await;
        let mut other = lake.raw.begin().await.expect("begin");
        let locked =
            sqlx::query("SELECT 1 FROM webhooks WHERE webhook_id = $1 FOR NO KEY UPDATE NOWAIT")
                .bind(hook.as_str())
                .execute(&mut *other)
                .await;
        other.rollback().await.expect("rollback");
        drop(held);
        locked
    };
    let (updated, locked) = tokio::join!(lake.try_run(update), meanwhile);
    assert!(
        locked.is_ok(),
        "the hook was locked while resolving: {locked:?}"
    );
    assert!(updated.is_ok(), "{updated:?}");
}

//! What fires, and what it sends.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hmac;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::sync::Arc;

use liberty_store::{ChangedTxn, Materializer, NoCache, Seq};

use super::super::evaluate::{Work, fire};
use super::super::profiles::Profiles;
use super::harness::*;
use super::receiver::{Received, Receiver};

const SECRET: &str = "liberty-test-secret";

/// `t=<ms>,v1=<base64url HMAC-SHA256(secret, "<ms>.<body>")>`, computed
/// here with `ring` directly (not through the product's signer).
fn signature(secret: &str, millis: &str, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mut context = hmac::Context::with_key(&key);
    context.update(millis.as_bytes());
    context.update(b".");
    context.update(body);
    format!("t={millis},v1={}", URL_SAFE_NO_PAD.encode(context.sign()))
}

#[test]
fn the_independent_signature_matches_the_sanity_webhook_vector() {
    // The construction of `@sanity/webhook` 4.0.4's `encodeSignatureHeader`,
    // computed for this input with Node's `crypto`.
    let header = signature(
        SECRET,
        "1700000000000",
        br#"{"_id":"doc-1","_type":"post"}"#,
    );
    assert_eq!(
        header,
        "t=1700000000000,v1=iAxsUD8XANk0Q5B7DndTftIhJuBEylPaIn-Zs1kfGP0"
    );
}

#[sqlx::test(migrations = false)]
async fn a_create_fires_once_signed_with_its_headers(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    let hook = lake
        .hook(json!({
            "url": receiver.url("/in"), "secret": SECRET,
            "rule": {"on": ["create"], "filter": "_type == \"post\""},
            "headers": [{"name": "X-Custom", "value": "c1"}],
        }))
        .await;
    lake.commit("t1", create("a", "post", "Hello")).await;
    let mut node = lake.workers();
    node.until(|| receiver.received().len() == 1).await;
    for _ in 0..3 {
        node.pass().await;
    }
    settle().await;
    let received = receiver.received();
    assert_eq!(received.len(), 1, "fires once");
    let request = &received[0];
    assert_eq!(request.method, http::Method::POST);
    assert_eq!(request.path, "/in");
    let millis = request.header("sanity-webhook-signature")[2..15].to_owned();
    assert_eq!(
        request.header("sanity-webhook-signature"),
        signature(SECRET, &millis, &request.body)
    );
    for (name, value) in [
        ("sanity-operation", "create"),
        ("sanity-document-id", "a"),
        ("sanity-dataset", "d1"),
        ("sanity-project-id", "p1"),
        ("sanity-webhook-id", hook.as_str()),
        ("sanity-transaction-id", "t1"),
        ("content-type", "application/json"),
        ("user-agent", "Sanity.io webhook delivery"),
        ("x-custom", "c1"),
    ] {
        assert_eq!(request.header(name), value, "{name}");
    }
    uuid::Uuid::try_parse(request.header("idempotency-key")).expect("the key is the message id");
    let body = request.json();
    assert_eq!(
        (&body["_id"], &body["title"]),
        (&json!("a"), &json!("Hello"))
    );
    delivered(&lake, &hook, 1).await;
}

#[sqlx::test(migrations = false)]
async fn a_filter_excludes_and_a_projection_shapes_the_body(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    lake.hook(json!({
        "url": receiver.url("/in"),
        "rule": {"on": ["create"], "filter": "_type == \"post\"",
                 "projection": "{title, \"kind\": _type}"},
    }))
    .await;
    lake.commit("t1", create("page-1", "page", "Ignored")).await;
    lake.commit("t2", create("post-1", "post", "Kept")).await;
    let mut node = lake.workers();
    node.until(|| !receiver.received().is_empty()).await;
    node.pass().await;
    settle().await;
    let bodies: Vec<_> = receiver.received().iter().map(Received::json).collect();
    assert_eq!(bodies, [json!({"title": "Kept", "kind": "post"})]);
}

/// `now()` in a rule reads the transaction's commit time (as in listener
/// filters), not when the worker got to it: a late or retried pass
/// decides as the first one would have.
#[sqlx::test(migrations = false)]
async fn now_in_a_rule_is_the_commit_time(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    let rule = json!({"on": ["create"], "projection": "{\"now\": now()}"});
    lake.hook(json!({"url": receiver.url("/in"), "rule": rule}))
        .await;
    lake.commit("t1", create("post-1", "post", "Kept")).await;
    let entry = lake.store.log_since(&lake.ds, Seq::from(0), 1).await;
    let txn = ChangedTxn::<()>::decode(entry.expect("log")[0].clone()).expect("decodes");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let mut node = lake.workers();
    node.until(|| !receiver.received().is_empty()).await;
    let body = receiver.received()[0].json();
    let now = body["now"].as_str().and_then(liberty_groq::DateTime::parse);
    assert_eq!(now, Some(txn.now));
}

#[sqlx::test(migrations = false)]
async fn updates_and_deletes_fire_with_both_sides(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    lake.hook(json!({
        "url": receiver.url("/in"),
        "rule": {"on": ["update", "delete"],
                 "projection": "{_id, \"before\": before().title, \"after\": after().title}"},
    }))
    .await;
    lake.commit("t1", create("a", "post", "One")).await;
    lake.commit(
        "t2",
        json!([{"patch": {"id": "a", "set": {"title": "Two"}}}]),
    )
    .await;
    lake.commit("t3", json!([{"delete": {"id": "a"}}])).await;
    let mut node = lake.workers();
    node.until(|| receiver.received().len() == 2).await;
    let seen: Vec<_> = receiver
        .received()
        .iter()
        .map(|r| (r.header("sanity-operation").to_owned(), r.json()))
        .collect();
    assert_eq!(
        seen,
        [
            (
                "update".to_owned(),
                json!({"_id": "a", "before": "One", "after": "Two"})
            ),
            (
                "delete".to_owned(),
                json!({"_id": "a", "before": "Two", "after": null})
            ),
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn a_transaction_reads_only_documents_a_hook_can_fire_on(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let url = json!("http://127.0.0.1:9/in");
    let published = lake.hook(json!({"name": "a", "url": url})).await;
    let posts = lake
        .hook(json!({"name": "b", "url": url, "rule": {"on": ["create"], "filter": "_type == \"post\""}}))
        .await;
    let mutations = json!([
        {"create": {"_id": "drafts.d", "_type": "post"}},
        {"create": {"_id": "p", "_type": "post"}},
        {"create": {"_id": "q", "_type": "page"}},
    ]);
    lake.commit("t1", mutations).await;
    let outbox = lake.store.webhook_outbox();
    let mut profiles = Profiles::new(&lake.wiring, 8);
    let mut hooks = Vec::new();
    for id in [&published, &posts] {
        let stored = outbox.hook(id).await.expect("read").expect("a hook");
        hooks.push(profiles.open(&stored).expect("opens"));
    }
    let entry = lake
        .store
        .log_since(&lake.ds, Seq::from(0), 1)
        .await
        .expect("log");
    let txn = Arc::new(ChangedTxn::decode(entry[0].clone()).expect("decodes"));
    let bodies = Materializer::new(lake.store.clone(), lake.ds.clone(), Arc::new(NoCache));
    let (fired, work) = fire(
        (&lake.store, &lake.ds, &bodies),
        &txn,
        &hooks,
        (&limits(), liberty_core::Limits::DEFAULT.query),
    )
    .await
    .expect("decided");
    // The draft is no hook's: its body is never read. Two documents, two
    // hooks: four rules.
    assert_eq!(
        work,
        Work {
            documents_read: 2,
            rules_run: 4
        }
    );
    let fired: Vec<_> = fired
        .iter()
        .map(|f| (f.hook, f.document.to_string()))
        .collect();
    assert_eq!(
        fired,
        [
            (0, "p".to_owned()),
            (1, "p".to_owned()),
            (0, "q".to_owned())
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn hooks_and_workers_compile_one_rule_once(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let rule = json!({"on": ["create"], "filter": "_type == \"post\"", "projection": "{_id}"});
    let url = json!("http://127.0.0.1:9/in");
    let mut ids = Vec::new();
    for name in ["a", "b"] {
        ids.push(
            lake.hook(json!({"name": name, "url": url, "rule": rule}))
                .await,
        );
    }
    let outbox = lake.store.webhook_outbox();
    // Each worker keeps its own profiles; both compile through the
    // process's compiled queries.
    let (mut enqueue, mut deliver) = (
        Profiles::new(&lake.wiring, 8),
        Profiles::new(&lake.wiring, 8),
    );
    for id in &ids {
        let stored = outbox.hook(id).await.expect("read").expect("a hook");
        enqueue.open(&stored).expect("opens");
        deliver.open(&stored).expect("opens");
    }
    // The filter and the projection compiled once, for the first hook's
    // first profile; the other three profiles reuse both.
    let tally = lake.wiring.queries.stats();
    assert_eq!((tally.misses, tally.hits), (2, 6));
}

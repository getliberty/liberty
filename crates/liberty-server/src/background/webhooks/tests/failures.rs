//! Failures that stay with one hook, one rule or one message: a hook that
//! does not open, a rule over its budget, and a hook read that fails while
//! other attempts are in flight; and the one that stops a dataset: a log
//! with a gap, which its cursor never moves past (unlike a stretch history
//! retention pruned, which it goes on after).

use std::net::IpAddr;
use std::time::Duration;

use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::super::PeriodicTask as _;
use super::harness::*;
use super::receiver::Receiver;

/// A public address the resolver answers: no test sends to it (only the
/// enqueue worker runs where it is used).
fn public() -> IpAddr {
    "8.8.8.8".parse().expect("address")
}

/// `count` posts created in one transaction.
fn posts(count: usize) -> Json {
    let creates: Vec<Json> = (0..count)
        .map(|n| json!({"create": {"_id": format!("p{n}"), "_type": "post", "title": "T"}}))
        .collect();
    Json::Array(creates)
}

#[sqlx::test(migrations = false)]
async fn a_hook_that_does_not_open_fails_its_messages_and_the_others_go_on(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&[public()]);
    let healthy = lake
        .hook(json!({"name": "healthy", "url": "http://hooks.test/a"}))
        .await;
    let broken = lake
        .hook(json!({"name": "broken", "url": "http://hooks.test/b",
                     "secret": "a-secret-of-some-length"}))
        .await;
    // One byte of the sealed secret's tag changed: it no longer opens.
    lake.execute(
        "UPDATE webhooks SET secret_sealed = set_byte(secret_sealed,
           length(secret_sealed) - 1, get_byte(secret_sealed, length(secret_sealed) - 1) # 1)
         WHERE webhook_id = $1",
        &broken,
    )
    .await;
    let mut node = lake.workers();
    lake.commit("t1", create("a", "post", "A")).await;
    node.enqueue.tick().await.expect("enqueue");
    lake.commit("t2", create("b", "post", "B")).await;
    node.enqueue.tick().await.expect("enqueue");
    let queued = vec![("queued".to_owned(), 0); 2];
    assert_eq!(
        messages(&lake, &healthy).await,
        queued,
        "the cursor moved on"
    );
    let failed = vec![("failure".to_owned(), 0); 2];
    assert_eq!(
        messages(&lake, &broken).await,
        failed,
        "one per transaction"
    );
}

#[sqlx::test(migrations = false)]
async fn a_rule_over_its_step_budget_fails_and_other_datasets_go_on(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut lake = Lake::new(pool, connect).await;
    lake.wiring.query_limits.max_steps = 200;
    lake.resolver.answer(&[public()]);
    let other = lake.dataset("d2").await;
    lake.commit("t0", posts(50)).await;
    let heavy = lake
        .hook(json!({"name": "heavy", "url": "http://hooks.test/a",
                     "rule": {"on": ["create"], "projection": "{\"all\": *[_type == \"post\"]{title}}"}}))
        .await;
    let light = lake
        .hook(json!({"name": "light", "url": "http://hooks.test/b", "dataset": "d2"}))
        .await;
    lake.commit("t1", create("a", "post", "A")).await;
    lake.commit_in(&other, "t2", create("b", "post", "B")).await;
    let mut node = lake.workers();
    node.enqueue.tick().await.expect("enqueue");
    assert_eq!(messages(&lake, &heavy).await, [("failure".to_owned(), 0)]);
    assert_eq!(messages(&lake, &light).await, [("queued".to_owned(), 0)]);
}

#[sqlx::test(migrations = false)]
async fn a_rule_past_its_deadline_fails_its_message(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&[public()]);
    lake.commit("t0", posts(60)).await;
    // Quadratic: each post counts the posts titled other than it.
    let projection = "{\"all\": *[_type == \"post\"]{title, \"n\": count(*[title != ^.title])}}";
    let heavy = lake
        .hook(json!({"name": "heavy", "url": "http://hooks.test/a",
                     "rule": {"on": ["create"], "projection": projection}}))
        .await;
    lake.commit("t1", create("a", "post", "A")).await;
    let limits = liberty_core::WebhookLimits {
        rule_timeout: Duration::ZERO,
        ..limits()
    };
    let mut node = lake.workers_with(limits, None);
    node.enqueue.tick().await.expect("enqueue");
    assert_eq!(messages(&lake, &heavy).await, [("failure".to_owned(), 0)]);
}

#[sqlx::test(migrations = false)]
async fn a_hook_read_that_fails_never_cuts_other_attempts_short(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.allow(LOOPBACK).await;
    let receiver = Receiver::start(Vec::new()).await;
    let first = lake
        .hook(json!({"name": "first", "url": receiver.url("/a")}))
        .await;
    let unreadable = lake
        .hook(json!({"name": "unreadable", "url": receiver.url("/b")}))
        .await;
    lake.commit("t1", create("a", "post", "A")).await;
    let mut node = lake.workers();
    node.enqueue.tick().await.expect("enqueue");
    // A stored value the store cannot read back: its hook read fails.
    lake.execute(
        "UPDATE webhooks SET dataset_name = 'Not a dataset!' WHERE webhook_id = $1",
        &unreadable,
    )
    .await;
    let pass = node.deliver.tick().await;
    assert!(pass.is_err(), "the failed read ends the pass: {pass:?}");
    assert_eq!(
        messages(&lake, &first).await,
        [("success".to_owned(), 0)],
        "the attempt in flight finished and was recorded"
    );
}

/// The dataset's webhook cursor.
async fn cursor(lake: &Lake) -> i64 {
    sqlx::query_scalar("SELECT seq FROM webhook_cursors WHERE dataset_id = $1")
        .bind(lake.ds.id)
        .fetch_one(&lake.raw)
        .await
        .expect("cursor")
}

/// A log that skips a position (seq 3 after 1) is a corrupt log
/// (`Corruption::LogGap`, read twice): the cursor stays before it and
/// nothing after it is enqueued, pass after pass.
#[sqlx::test(migrations = false)]
async fn the_cursor_never_moves_past_a_gap_in_the_log(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&[public()]);
    let hook = lake
        .hook(json!({"name": "a", "url": "http://hooks.test/a"}))
        .await;
    let mut node = lake.workers();
    lake.commit("t1", create("a", "post", "A")).await;
    node.enqueue.tick().await.expect("enqueue");
    assert_eq!(messages(&lake, &hook).await.len(), 1);
    let at = cursor(&lake).await;
    // A transaction stamped at the position after next: its index and log
    // rows first, as the write path writes them (migration 0070).
    for sql in [
        "INSERT INTO txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT dataset_id, 't1-forged', committed_at, hint_lsn, doc_ids, prev_revs
           FROM txn_index WHERE dataset_id = $1 AND txn_id = 't1'",
        "INSERT INTO txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         SELECT dataset_id, 't1-forged', committed_at, author, mutations, effects
           FROM txn_log WHERE dataset_id = $1 AND txn_id = 't1'",
        "INSERT INTO txn_seq (dataset_id, seq, txn_id)
         SELECT dataset_id, seq + 2, 't1-forged' FROM txn_seq
          WHERE dataset_id = $1 AND txn_id = 't1'",
    ] {
        sqlx::query(sql)
            .bind(lake.ds.id)
            .execute(&lake.raw)
            .await
            .expect(sql);
    }
    for _ in 0..2 {
        node.enqueue.tick().await.expect("a pass goes on");
        assert_eq!(cursor(&lake).await, at, "the cursor stays before the gap");
        assert_eq!(messages(&lake, &hook).await.len(), 1, "nothing past it");
    }
}

/// Transactions history retention deleted before the worker read them are
/// not a gap: the cursor goes on after the retention watermark (the loss
/// recorded as an error), and later transactions fire as before.
#[sqlx::test(migrations = false)]
async fn the_cursor_goes_on_after_transactions_retention_pruned(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&[public()]);
    let hook = lake
        .hook(json!({"name": "a", "url": "http://hooks.test/a"}))
        .await;
    let mut node = lake.workers();
    lake.commit("t1", create("a", "post", "A")).await;
    node.enqueue.tick().await.expect("enqueue");
    let at = cursor(&lake).await;
    lake.commit("t2", create("b", "post", "B")).await;
    lake.commit("t3", create("c", "post", "C")).await;
    // Retention pruned t2 and t3 (as `retention::write` does: the
    // positions go, the watermark records them).
    for sql in [
        "DELETE FROM txn_docs WHERE dataset_id = $1 AND seq > $2",
        "DELETE FROM txn_seq WHERE dataset_id = $1 AND seq > $2",
        "INSERT INTO history_retention (dataset_id, pruned_through_seq) VALUES ($1, $2 + 2)",
    ] {
        sqlx::query(sql)
            .bind(lake.ds.id)
            .bind(at)
            .execute(&lake.raw)
            .await
            .expect(sql);
    }
    lake.commit("t4", create("d", "post", "D")).await;
    node.enqueue
        .tick()
        .await
        .expect("a pass over the pruned stretch");
    assert_eq!(cursor(&lake).await, at + 2, "on after the watermark");
    node.enqueue.tick().await.expect("enqueue");
    assert_eq!(cursor(&lake).await, at + 3);
    assert_eq!(messages(&lake, &hook).await.len(), 2, "t1 and t4");
}

/// A message that can never be read fails by itself: the other hooks'
/// messages of the same claim are sent.
#[sqlx::test(migrations = false)]
async fn an_unreadable_message_fails_alone(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, connect).await;
    lake.resolver.answer(&["8.8.8.8".parse().expect("address")]);
    let broken = lake
        .hook(json!({"name": "one", "url": "http://hooks.test/a"}))
        .await;
    let sound = lake
        .hook(json!({"name": "two", "url": "http://hooks.test/b"}))
        .await;
    let mut node = lake.workers();
    lake.commit("t1", create("a", "post", "A")).await;
    node.enqueue.tick().await.expect("enqueue");
    lake.execute(
        "UPDATE webhook_messages SET dataset_name = 'Not A Dataset' WHERE webhook_id = $1",
        &broken,
    )
    .await;
    let outbox = lake.store.webhook_outbox();
    let lease = Duration::from_secs(60);
    let claimed = outbox.claim("this", 16, lease).await.expect("claim");
    let hooks: Vec<_> = claimed.iter().map(|m| m.webhook.to_string()).collect();
    assert_eq!(hooks, [sound.to_string()]);
    let again = outbox.claim("other", 16, lease).await.expect("claim");
    assert!(again.is_empty(), "settled, not leased: {again:?}");
}

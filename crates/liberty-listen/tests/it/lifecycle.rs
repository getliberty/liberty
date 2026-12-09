//! The tailer's lifecycle against the log (review round 1): an idle
//! tailer's position, a document deleted and created again, a resume past
//! a lagging tailer on another node. Human review: concurrency.

use std::time::Duration;

use liberty_core::ListenLimits;
use liberty_listen::{End, Hub, Opening};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{Lake, Listener, OPTIONS, ending, events, opened, quiet, sequenced};

fn ids(got: &[serde_json::Value]) -> Vec<String> {
    got.iter()
        .map(|event| event["id"].as_str().unwrap().to_owned())
        .collect()
}

/// A poll no test waits for: only a wake-up delivers in time.
fn notify_only() -> ListenLimits {
    ListenLimits {
        tailer_poll: Duration::from_secs(3_600),
        ..ListenLimits::DEFAULT
    }
}

/// A subscriber registering with an idle (not yet exited) tailer gets only
/// what commits after it, not what the tailer skipped while idle.
#[sqlx::test]
async fn subscriber_of_an_idle_tailer_gets_only_later_commits(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    drop(lake.listen(Listener::new("*")).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    sequenced(&lake, 1).await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let mut sub = lake.listen(Listener::new("*")).await;
    quiet(&mut sub, Duration::from_millis(2_000)).await;
    lake.commit("t2", r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await;
    assert_eq!(ids(&events(&mut sub, 1).await), ["t2#b"]);
}

/// Studio's publish flow: edited, deleted, created again; a listener that
/// needs bodies reads the edit only after the re-create.
#[sqlx::test]
async fn listener_reads_through_a_delete_and_recreate(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::with_limits(pool, &connect, notify_only()).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#)
        .await;
    sequenced(&lake, 1).await;
    // A filter on content: its tailer needs each document's bodies.
    let mut sub = lake.listen(Listener::new("*[n > 0]")).await;
    for (txn, mutations) in [
        ("t2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        ("t3", r#"[{"delete":{"id":"a"}}]"#),
        ("t4", r#"[{"create":{"_id":"a","_type":"t","n":9}}]"#),
        ("t5", r#"[{"patch":{"id":"a","set":{"n":10}}}]"#),
    ] {
        lake.commit(txn, mutations).await;
    }
    let got = events(&mut sub, 4).await;
    assert_eq!(ids(&got), ["t2#a", "t3#a", "t4#a", "t5#a"]);
    let transitions: Vec<_> = got.iter().map(|e| e["transition"].clone()).collect();
    assert_eq!(transitions, ["update", "disappear", "appear", "update"]);
}

/// The same chain read by a resume from the log.
#[sqlx::test]
async fn resume_reads_through_a_delete_and_recreate(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    for (txn, mutations) in [
        ("t1", r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#),
        ("t2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        ("t3", r#"[{"delete":{"id":"a"}}]"#),
        ("t4", r#"[{"create":{"_id":"a","_type":"t","n":9}}]"#),
        ("t5", r#"[{"patch":{"id":"a","set":{"n":10}}}]"#),
    ] {
        lake.commit(txn, mutations).await;
    }
    sequenced(&lake, 5).await;
    let mut listener = Listener::new("*[n > 0]");
    listener.resume = Some("t1#a".to_owned());
    let mut sub = lake.listen(listener).await;
    assert_eq!(
        ids(&events(&mut sub, 4).await),
        ["t2#a", "t3#a", "t4#a", "t5#a"]
    );
}

/// Two nodes: node B's tailer idles behind; a client that saw the first
/// document of t2 on node A resumes on node B and gets the rest of t2
/// once, never again from B's live feed (`skip_through`).
#[sqlx::test]
async fn resume_past_a_lagging_tailer_keeps_the_rest_of_the_transaction(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let other = liberty_store::Store::from_pool(
        PgPoolOptions::new()
            .max_connections(4)
            .connect_lazy_with(connect.clone()),
        OPTIONS,
    )
    .unwrap();
    let hub_b = Hub::new(other, ListenLimits::DEFAULT);
    lake.commit("t1", r#"[{"create":{"_id":"x","_type":"t"}}]"#)
        .await;
    sequenced(&lake, 1).await;
    drop(
        hub_b
            .subscribe(&lake.ds, Listener::new("*").to_spec(), None)
            .await
            .unwrap(),
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    lake.commit(
        "t2",
        r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"b","_type":"t"}}]"#,
    )
    .await;
    sequenced(&lake, 2).await;
    let token = "t2#a".parse().unwrap();
    let mut sub = hub_b
        .subscribe(&lake.ds, Listener::new("*").to_spec(), Some(token))
        .await
        .unwrap();
    assert_eq!(ids(&events(&mut sub, 1).await), ["t2#b"]);
    quiet(&mut sub, Duration::from_millis(1_500)).await;
}

/// History retention pruning past a live tailer's cursor is not log
/// corruption: active listeners are reset instead of halting the dataset,
/// and the tailer advances past the retention watermark so reconnecting
/// listeners receive `Opening::Reset` and stream subsequent commits.
#[sqlx::test]
async fn retention_pruning_resets_active_listeners_and_continues_streaming(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::with_limits(pool, &connect, notify_only()).await;
    let mut sub = lake.listen(Listener::new("*")).await;
    let mut sibling = lake.listen(Listener::new("*[_type == 't']")).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    assert_eq!(ids(&events(&mut sub, 1).await), ["t1#a"]);
    assert_eq!(ids(&events(&mut sibling, 1).await), ["t1#a"]);
    // Simulate history retention pruning seqs 1..=3 while the tailer stands
    // at seq 1: the next real commit (`t4`) is stamped at seq 4 (`pruned_through_seq + 1`)
    // and wakes the tailer via `NOTIFY`.
    for sql in [
        "DELETE FROM txn_docs WHERE dataset_id = $1 AND seq <= 3",
        "DELETE FROM txn_seq WHERE dataset_id = $1 AND seq <= 3",
        "INSERT INTO history_retention (dataset_id, pruned_through_seq) VALUES ($1, 3)",
    ] {
        sqlx::query(sql)
            .bind(lake.ds.id)
            .execute(&lake.db)
            .await
            .unwrap();
    }
    lake.commit("t4", r#"[{"create":{"_id":"d","_type":"t"}}]"#)
        .await;
    assert!(matches!(
        ending(&mut sub).await,
        Some(End::Reset {
            after: 1,
            through: 3,
        })
    ));
    assert!(matches!(
        ending(&mut sibling).await,
        Some(End::Reset {
            after: 1,
            through: 3,
        })
    ));
    // Reconnecting immediately with the pruned event id must succeed (not be
    // refused with `ListenError::Halted`) and open with `Opening::Reset`.
    let mut listener = Listener::new("*");
    listener.resume = Some("t1#a".to_owned());
    let mut reconnected = lake
        .try_listen(listener)
        .await
        .expect("reconnecting after retention reset must not be halted");
    assert_eq!(opened(&reconnected), Opening::Reset);
    // Subsequent commits stream normally without halting.
    lake.commit("t5", r#"[{"create":{"_id":"e","_type":"t"}}]"#)
        .await;
    assert_eq!(ids(&events(&mut reconnected, 1).await), ["t5#e"]);
}

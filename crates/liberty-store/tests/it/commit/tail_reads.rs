//! The reads a listener tailer makes besides `log_since`: the log head,
//! a document as a sequenced transaction left it, and the `LISTEN` wake-ups.
//! Human review: concurrency.

use std::time::Duration;

use liberty_core::DocumentId;
use liberty_store::{LogWake, Seq};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{Lake, txn};
use crate::queue::support::queue_scans;

fn id(id: &str) -> DocumentId {
    id.parse().unwrap()
}

async fn seq(lake: &Lake, t: &str) -> Seq {
    lake.store.seq_of(&lake.ds, &txn(t)).await.unwrap().unwrap()
}

async fn after(lake: &Lake, doc: &str, t: &str) -> Option<Value> {
    let at = seq(lake, t).await;
    lake.store
        .document_after(&lake.ds, &id(doc), at, &txn(t))
        .await
        .unwrap()
}

/// `body.key` as JSON text (`Value` has no equality).
fn field(body: &Value, key: &str) -> String {
    body.as_object().unwrap().get(key).unwrap().to_json_string()
}

fn numbers(bodies: Vec<Option<Value>>) -> Vec<String> {
    bodies
        .into_iter()
        .map(|body| field(&body.unwrap(), "n"))
        .collect()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn log_head_is_the_newest_seq(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::ORIGIN);
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    lake.commit("t2", r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await
        .unwrap();
    lake.sequenced().await;
    assert_eq!(lake.store.log_head(&lake.ds).await.unwrap(), Seq::from(2));
}

/// Each revision of a document edited three times, then deleted: rolled
/// back from wherever the current row is.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn document_after_rolls_back_through_later_writes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#)
        .await
        .unwrap();
    for (t, n) in [("t2", 2), ("t3", 3)] {
        let patch = format!(r#"[{{"patch":{{"id":"a","set":{{"n":{n}}}}}}}]"#);
        lake.commit(t, &patch).await.unwrap();
    }
    lake.sequenced().await;
    for (t, n) in [("t1", "1"), ("t2", "2"), ("t3", "3")] {
        let body = after(&lake, "a", t).await.unwrap();
        assert_eq!(field(&body, "n"), n, "after {t}");
        assert_eq!(field(&body, "_rev"), format!("{t:?}"), "after {t}");
    }
    lake.commit("t4", r#"[{"delete":{"id":"a"}}]"#)
        .await
        .unwrap();
    lake.sequenced().await;
    assert!(after(&lake, "a", "t4").await.is_none());
    let body = after(&lake, "a", "t2").await.unwrap();
    assert_eq!(field(&body, "n"), "2");
}

/// A walk per id, in caller order, including a deletion, re-creation,
/// an unchanged row and repeated ids. A missing target must fail the batch.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn documents_after_keeps_historical_walks_separate(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    for (t, mutations) in [
        (
            "t1",
            r#"[{"create":{"_id":"a","_type":"t","n":1}},
                   {"create":{"_id":"b","_type":"t","n":2}},
                   {"create":{"_id":"c","_type":"t","n":3}}]"#,
        ),
        (
            "t2",
            r#"[{"delete":{"id":"a"}},{"patch":{"id":"b","set":{"n":4}}}]"#,
        ),
        ("t3", r#"[{"create":{"_id":"a","_type":"t","n":5}}]"#),
    ] {
        lake.commit(t, mutations).await.unwrap();
    }
    lake.sequenced().await;
    let (a, b, c) = (id("a"), id("b"), id("c"));
    let first = seq(&lake, "t1").await;
    let bodies = lake
        .store
        .documents_after(&lake.ds, &[&c, &a, &b, &a], first, &txn("t1"))
        .await
        .unwrap();
    assert_eq!(numbers(bodies), ["3", "1", "2", "1"]);

    let second = seq(&lake, "t2").await;
    let bodies = lake
        .store
        .documents_after(&lake.ds, &[&a, &b], second, &txn("t2"))
        .await
        .unwrap();
    assert!(bodies[0].is_none());
    assert_eq!(field(bodies[1].as_ref().unwrap(), "n"), "4");
    for absent in [&c, &id("unknown")] {
        let read = lake
            .store
            .documents_after(&lake.ds, &[&a, absent, &b], second, &txn("t2"))
            .await;
        assert!(matches!(
            read,
            Err(liberty_store::StoreError::InvalidStoredValue { .. })
        ));
    }
}

/// Studio's publish flow deletes a document and creates it again: each
/// revision before, between and after one and two delete/re-create
/// cycles is still found.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn document_after_rolls_back_across_delete_and_recreate(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let writes = [
        ("t1", r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#),
        ("t2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#),
        ("t3", r#"[{"delete":{"id":"a"}}]"#),
        ("t4", r#"[{"create":{"_id":"a","_type":"t","n":4}}]"#),
        ("t5", r#"[{"patch":{"id":"a","set":{"n":5}}}]"#),
        ("t6", r#"[{"delete":{"id":"a"}}]"#),
        ("t7", r#"[{"create":{"_id":"a","_type":"t","n":7}}]"#),
    ];
    for (t, mutations) in writes {
        lake.commit(t, mutations).await.unwrap();
    }
    lake.sequenced().await;
    for (t, n) in [
        ("t1", "1"),
        ("t2", "2"),
        ("t4", "4"),
        ("t5", "5"),
        ("t7", "7"),
    ] {
        let body = after(&lake, "a", t)
            .await
            .unwrap_or_else(|| panic!("after {t}"));
        assert_eq!(field(&body, "n"), n, "after {t}");
    }
    for t in ["t3", "t6"] {
        assert!(after(&lake, "a", t).await.is_none(), "deleted by {t}");
    }
}

async fn hold_sequencer(lake: &Lake) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut read = lake.db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(liberty_write.seq_lock_class(), $1)")
        .bind(lake.ds.id)
        .execute(&mut *read)
        .await
        .unwrap();
    read
}

/// One pending transaction affects both documents. Repeated IDs must each
/// roll back that edit, sharing the work of finding the pending keys.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn documents_after_reads_the_pending_queue_once(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "t1",
        r#"[{"create":{"_id":"a","_type":"t","n":1}},
            {"create":{"_id":"b","_type":"t","n":2}}]"#,
    )
    .await
    .unwrap();
    lake.sequenced().await;
    let at = seq(&lake, "t1").await;
    let read = hold_sequencer(&lake).await;
    lake.commit(
        "t2",
        r#"[{"patch":{"id":"a","set":{"n":3}}},{"delete":{"id":"b"}}]"#,
    )
    .await
    .unwrap();
    let (a, b) = (id("a"), id("b"));
    let restored = lake
        .store
        .documents_after(&lake.ds, &[&b, &a, &b], at, &txn("t1"))
        .await
        .unwrap();
    assert_eq!(numbers(restored), ["2", "1", "2"]);

    check_queue_scans(read, lake.ds.id, at).await;
}

async fn check_queue_scans(mut read: sqlx::Transaction<'static, sqlx::Postgres>, ds: i32, at: Seq) {
    // Compare the same physical plan. Its join may perform several index
    // probes, but repeating the walk must not repeat those probes.
    sqlx::raw_sql("SET LOCAL plan_cache_mode = force_generic_plan")
        .execute(&mut *read)
        .await
        .unwrap();
    // Warm the prepared statement before measuring both deltas.
    let mut scans = [0_i64; 3];
    for (count, ids) in scans.iter_mut().zip([&["a"][..], &["a"], &["b", "a", "b"]]) {
        sqlx::query(include_str!("../../../src/log/bodies/document_after.sql"))
            .bind(ds)
            .bind(ids)
            .bind(i64::try_from(at.get()).unwrap())
            .fetch_all(&mut *read)
            .await
            .unwrap();
        *count = queue_scans(&mut read).await;
    }
    read.rollback().await.unwrap();
    let [warm, first, total] = scans;
    assert!(first > warm);
    assert_eq!(total - first, first - warm, "three walks vs one");
}

/// A later write still pending (not sequenced) is rolled back too.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn document_after_includes_pending_later_writes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#)
        .await
        .unwrap();
    lake.sequenced().await;
    let at = seq(&lake, "t1").await;
    // A write left pending as by a node that died before sequencing it.
    let held = hold_sequencer(&lake).await;
    lake.commit("t2", r#"[{"patch":{"id":"a","set":{"n":2}}}]"#)
        .await
        .unwrap();
    let body = lake
        .store
        .document_after(&lake.ds, &id("a"), at, &txn("t1"))
        .await
        .unwrap()
        .unwrap();
    held.rollback().await.unwrap();
    assert_eq!(field(&body, "n"), "1");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn log_wakes_name_the_dataset_that_was_sequenced(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let mut wakes = lake.store.log_wakes().await.unwrap();
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    let wake = tokio::time::timeout(Duration::from_secs(5), wakes.next())
        .await
        .expect("no wake-up within 5 s")
        .unwrap();
    assert_eq!(wake, LogWake::Dataset(lake.ds.id));
}

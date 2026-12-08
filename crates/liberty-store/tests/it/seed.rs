//! Seed import through the transaction log: one transaction, `documents`
//! plus `txn_index`/`txn_log`/`txn_pending`, effects that replay.

mod shadow;

use std::fmt::Write as _;
use std::io::Cursor;

use liberty_core::AclMode;
use liberty_mendoza::Patch;
use liberty_store::{Store, StoreError, apply_effect, read_ndjson};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use crate::fixture::{dataset, doc, source, store};

async fn connection(connect: &PgConnectOptions) -> PgConnection {
    PgConnection::connect_with(connect).await.unwrap()
}

/// Every stored body by id.
async fn bodies(conn: &mut PgConnection) -> Vec<(String, Value)> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id, body::text FROM documents ORDER BY id")
            .fetch_all(conn)
            .await
            .unwrap();
    rows.into_iter()
        .map(|(id, body)| (id, serde_json::from_str(&body).unwrap()))
        .collect()
}

/// `txn_log.effects` of the transaction, as JSON.
async fn effects(conn: &mut PgConnection, txn: &str) -> Value {
    let text: String = sqlx::query_scalar("SELECT effects::text FROM txn_log WHERE txn_id = $1")
        .bind(txn)
        .fetch_one(conn)
        .await
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn patch(effects: &Value, id: &str, which: &str) -> Patch {
    let wire: liberty_value::Value = effects[id][which].to_string().parse().unwrap();
    Patch::from_value(&wire).unwrap()
}

/// Applies `patch` to `left` as a client does (`apply_effect`: without
/// `_rev`, then at revision `rev`) and returns the result as JSON, so
/// assertions compare like with like.
fn apply(left: &Value, patch: &Patch, rev: &str) -> Value {
    let left: liberty_value::Value = left.to_string().parse().unwrap();
    let out = apply_effect(&left, patch, &rev.parse().unwrap()).unwrap();
    serde_json::from_str(&out.to_json_string()).unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn import_writes_documents_and_one_pending_transaction(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    let docs = vec![
        doc("a", r#","_createdAt":"2020-01-01T00:00:00Z","title":"A""#),
        doc("drafts.a", r#","_rev":"ignored""#),
    ];
    let report = store
        .import(&handle, source(docs), "author-1")
        .await
        .unwrap();
    assert_eq!(report.documents, 2);
    let txn = report.transaction.to_string();

    let mut conn = connection(&connect).await;
    let stored = bodies(&mut conn).await;
    assert_eq!(stored.len(), 2);
    for (_, body) in &stored {
        assert_eq!(
            body["_rev"],
            Value::String(txn.clone()),
            "_rev is the transaction"
        );
    }
    assert_eq!(
        stored[0].1["_createdAt"], "2020-01-01T00:00:00Z",
        "given value kept"
    );
    let now = stored[1].1["_createdAt"].as_str().unwrap().to_owned();
    assert_eq!(now.len(), "YYYY-MM-DDTHH:MM:SSZ".len(), "canonical: {now}");
    assert_eq!(stored[1].1["_updatedAt"].as_str(), Some(now.as_str()));

    let (doc_ids, prev_revs, author, pending): (Vec<String>, Vec<String>, String, i64) =
        sqlx::query_as(
            "SELECT i.doc_ids, i.prev_revs, l.author,
                    (SELECT count(*) FROM txn_pending p
                     WHERE p.txn_id = i.txn_id AND p.hint_lsn = i.hint_lsn)
             FROM txn_index i JOIN txn_log l USING (dataset_id, txn_id, committed_at)",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(doc_ids, ["a", "drafts.a"]);
    assert_eq!(prev_revs, ["", ""]);
    assert_eq!((author.as_str(), pending), ("author-1", 1));
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM txn_index), (SELECT count(*) FROM txn_log),
                (SELECT count(*) FROM txn_pending)",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1, 1));
    let mutations: String = sqlx::query_scalar("SELECT mutations::text FROM txn_log")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let mutations: Value = serde_json::from_str(&mutations).unwrap();
    assert_eq!(mutations[0]["createOrReplace"], stored[0].1);
    assert_eq!(mutations[1]["createOrReplace"], stored[1].1);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn import_log_replays_to_documents(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    let first = vec![
        doc("a", r#","n":1,"tags":["x","y"]"#),
        doc("b", r#","nested":{"k":[{"_key":"1","v":true}]}"#),
    ];
    let one = store.import(&handle, source(first), "seed").await.unwrap();
    let mut conn = connection(&connect).await;
    let before = bodies(&mut conn).await;
    let first_effects = effects(&mut conn, one.transaction.as_str()).await;
    for (id, body) in &before {
        let replayed = apply(
            &Value::Null,
            &patch(&first_effects, id, "apply"),
            one.transaction.as_str(),
        );
        assert_eq!(&replayed, body, "apply from null rebuilds {id}");
    }

    // Replacing records the previous revision and an effect pair between
    // the two revisions.
    let two = store
        .import(&handle, source(vec![doc("a", r#","n":2"#)]), "seed")
        .await
        .unwrap();
    let after = bodies(&mut conn).await;
    let second_effects = effects(&mut conn, two.transaction.as_str()).await;
    let applied = apply(
        &before[0].1,
        &patch(&second_effects, "a", "apply"),
        two.transaction.as_str(),
    );
    assert_eq!(applied, after[0].1);
    let revert = apply(
        &after[0].1,
        &patch(&second_effects, "a", "revert"),
        one.transaction.as_str(),
    );
    assert_eq!(revert, before[0].1);
    let prev_revs: Vec<String> =
        sqlx::query_scalar("SELECT prev_revs FROM txn_index WHERE txn_id = $1")
            .bind(two.transaction.as_str())
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(prev_revs, [one.transaction.to_string()]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn import_rejects_invalid_id_without_partial_write(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    let docs = vec![doc("good", ""), doc("bad id!", "")];
    let error = store
        .import(&handle, source(docs), "seed")
        .await
        .unwrap_err();
    assert!(
        matches!(&error, StoreError::InvalidDocument { id, .. } if id == "bad id!"),
        "{error}"
    );
    let mut conn = connection(&connect).await;
    let written: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM documents), (SELECT count(*) FROM txn_index),
                (SELECT count(*) FROM txn_log), (SELECT count(*) FROM txn_pending)",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(written, (0, 0, 0, 0));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn import_streams_several_batches_from_ndjson(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store: Store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    // ~2.5 MiB: more than two batches, read lazily from the NDJSON.
    let filler = "x".repeat(1_000);
    let mut ndjson = String::new();
    for i in 0..2_500 {
        writeln!(
            ndjson,
            r#"{{"_id":"doc-{i}","_type":"t","text":"{filler}é"}}"#
        )
        .unwrap();
    }
    let docs = read_ndjson(Cursor::new(ndjson.into_bytes()));
    let report = store.import(&handle, docs, "seed").await.unwrap();
    assert_eq!(report.documents, 2_500);
    let mut conn = connection(&connect).await;
    let (count, ok): (i64, bool) = sqlx::query_as(
        "SELECT count(*), bool_and(doc ->> 'text' LIKE '%é' AND updated_at = created_at
                                   AND idx = liberty_sql.shadow(doc) AND rev = doc ->> '_rev'
                                   AND type = doc ->> '_type')
         FROM documents",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!((count, ok), (2_500, true));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn import_refuses_a_repeated_id_across_batches(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    // The second `a` lands in a later batch than the first.
    let big = "x".repeat(1 << 20);
    let docs = vec![
        doc("a", ""),
        doc("b", &format!(r#","s":"{big}""#)),
        doc("a", ""),
    ];
    let error = store
        .import(&handle, source(docs), "seed")
        .await
        .unwrap_err();
    assert!(
        matches!(&error, StoreError::InvalidDocument { id, reason } if id == "a" && reason.contains("more than once")),
        "{error}"
    );
    let mut conn = connection(&connect).await;
    let written: i64 = sqlx::query_scalar("SELECT count(*) FROM documents")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(written, 0);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_dataset_is_empty_until_any_document_is_imported(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let handle = dataset(&store, AclMode::Public).await;
    assert!(store.is_empty(&handle).await.unwrap());
    // A draft alone makes the dataset non-empty: the check covers every id.
    store
        .import(&handle, source(vec![doc("drafts.a", "")]), "author-1")
        .await
        .unwrap();
    assert!(!store.is_empty(&handle).await.unwrap());
}

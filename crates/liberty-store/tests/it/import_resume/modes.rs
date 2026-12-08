//! Chunk boundaries, import modes (`create`, `createOrReplace`,
//! `createIfNotExists`), timestamp preservation, and duplicate-id refusal.

use liberty_core::AclMode;
use liberty_mendoza::Patch;
use liberty_store::{
    ChunkReport, DocumentNumber, ImportError, ImportMode, Seq, StoreError, apply_effect,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{
    connection, import_behind_writer, position, stored_bodies, txn_log_count, wait_sequenced,
};
use crate::commit::fixture::Lake;
use crate::fixture::{dataset, doc, source, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn chunks_commit_one_transaction_each(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    let chunk1 = store
        .import_chunk(
            &mut job,
            source(vec![doc("a", ""), doc("b", "")]),
            position(b"chunk-1"),
            "importer",
        )
        .await
        .unwrap();
    let ChunkReport::Committed(c1) = chunk1 else {
        panic!("expected committed chunk 1, got {chunk1:?}");
    };
    let chunk2 = store
        .import_chunk(
            &mut job,
            source(vec![doc("c", "")]),
            position(b"chunk-1chunk-2"),
            "importer",
        )
        .await
        .unwrap();
    let ChunkReport::Committed(c2) = chunk2 else {
        panic!("expected committed chunk 2, got {chunk2:?}");
    };
    let tx1 = c1.transaction.expect("chunk 1 wrote documents");
    let tx2 = c2.transaction.expect("chunk 2 wrote documents");
    assert_ne!(tx1, tx2);
    assert_eq!((c1.written, c2.written), (2, 1));
    assert_eq!(job.checkpoint.chunks, 2);
    assert_eq!(job.checkpoint.documents, 3);
    assert_eq!(job.checkpoint.position(), position(b"chunk-1chunk-2"));

    let mut conn = connection(&connect).await;
    assert_eq!(txn_log_count(&mut conn).await, 2);
    let stored = stored_bodies(&mut conn).await;
    assert_eq!(stored.len(), 3);
    assert_eq!(stored[0].1["_rev"], tx1.to_string());
    assert_eq!(stored[1].1["_rev"], tx1.to_string());
    assert_eq!(stored[2].1["_rev"], tx2.to_string());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn create_mode_refuses_existing_id_naming_it(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    store
        .import(&ds, source(vec![doc("existing", r#","v":1"#)]), "seed")
        .await
        .unwrap();

    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    let err = store
        .import_chunk(
            &mut job,
            source(vec![doc("fresh", ""), doc("existing", r#","v":2"#)]),
            position(b"ab"),
            "importer",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            StoreError::Import(ImportError::IdExists { id, document })
                if id.to_string() == "existing" && *document == DocumentNumber::new(2)
        ),
        "unexpected error: {err}"
    );
    assert_eq!(job.checkpoint.chunks, 0);
    let mut conn = connection(&connect).await;
    let stored = stored_bodies(&mut conn).await;
    assert_eq!(stored.len(), 1, "chunk rolled back cleanly");
    assert_eq!(stored[0].0, "existing");
    assert_eq!(stored[0].1["v"], 1);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn missing_mode_skips_existing_and_reports_them(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    store
        .import(&ds, source(vec![doc("keep", r#","v":1"#)]), "seed")
        .await
        .unwrap();

    let mut job = store
        .import_job(&ds, ImportMode::CreateIfNotExists, None)
        .await
        .unwrap();
    let report = store
        .import_chunk(
            &mut job,
            source(vec![doc("keep", r#","v":2"#), doc("added", r#","v":3"#)]),
            position(b"chunk1"),
            "importer",
        )
        .await
        .unwrap();
    let ChunkReport::Committed(c1) = report else {
        panic!("expected committed chunk, got {report:?}");
    };
    assert_eq!(c1.written, 1);
    assert_eq!(c1.skipped.len(), 1);
    assert_eq!(c1.skipped[0].id.to_string(), "keep");
    assert_eq!(c1.skipped[0].document, DocumentNumber::new(1));
    assert_eq!(job.checkpoint.documents, 2);

    let report2 = store
        .import_chunk(
            &mut job,
            source(vec![doc("keep", r#","v":9"#)]),
            position(b"chunk1chunk2"),
            "importer",
        )
        .await
        .unwrap();
    let ChunkReport::Committed(c2) = report2 else {
        panic!("expected committed chunk 2, got {report2:?}");
    };
    assert_eq!((c2.written, c2.transaction, c2.skipped.len()), (0, None, 1));
    assert_eq!(c2.skipped[0].document, DocumentNumber::new(3));
    assert_eq!(job.checkpoint.chunks, 2);

    let mut conn = connection(&connect).await;
    let stored = stored_bodies(&mut conn).await;
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].0, "added");
    assert_eq!(stored[1].0, "keep");
    assert_eq!(stored[1].1["v"], 1, "existing document left untouched");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn replace_mode_replaces(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let first = store
        .import(
            &ds,
            source(vec![doc("a", r#","v":1"#), doc("b", r#","v":1"#)]),
            "seed",
        )
        .await
        .unwrap();

    let mut job = store
        .import_job(&ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap();
    let report = store
        .import_chunk(
            &mut job,
            source(vec![doc("a", r#","v":2"#), doc("c", r#","v":3"#)]),
            position(b"replace"),
            "importer",
        )
        .await
        .unwrap();
    let ChunkReport::Committed(chunk) = report else {
        panic!("expected committed chunk, got {report:?}");
    };
    let txn = chunk.transaction.unwrap();
    assert_eq!(chunk.written, 2);
    assert_eq!(chunk.skipped.len(), 0);

    let mut conn = connection(&connect).await;
    let stored = stored_bodies(&mut conn).await;
    assert_eq!(stored.len(), 3);
    assert_eq!(
        (stored[0].0.as_str(), stored[0].1["v"].as_i64()),
        ("a", Some(2))
    );
    assert_eq!(stored[0].1["_rev"], txn.to_string());
    assert_eq!(
        (stored[1].0.as_str(), stored[1].1["v"].as_i64()),
        ("b", Some(1))
    );
    assert_eq!(stored[1].1["_rev"], first.transaction.to_string());
    assert_eq!(
        (stored[2].0.as_str(), stored[2].1["v"].as_i64()),
        ("c", Some(3))
    );

    // Sequenced log carries `previous_rev` and a mendoza effect replaying old → new.
    wait_sequenced(&store, &mut conn, ds.id).await;
    let log = store.log_since(&ds, Seq::ORIGIN, 10).await.unwrap();
    let replace_entry = log
        .iter()
        .find(|e| e.txn == txn)
        .expect("replace txn in log");
    let a_event = replace_entry
        .documents
        .iter()
        .find(|d| d.id.to_string() == "a")
        .expect("document a event");
    assert_eq!(
        a_event.previous_rev.as_ref().map(ToString::to_string),
        Some(first.transaction.to_string())
    );
    let effects: serde_json::Value = serde_json::from_str(&a_event.effects).unwrap();
    let patch_val: liberty_value::Value = effects["apply"].to_string().parse().unwrap();
    let patch = Patch::from_value(&patch_val).unwrap();
    let before: liberty_value::Value = serde_json::json!({
        "_id": "a",
        "_type": "t",
        "v": 1,
        "_createdAt": stored[1].1["_createdAt"],
        "_updatedAt": stored[1].1["_updatedAt"],
        "_rev": first.transaction.to_string(),
    })
    .to_string()
    .parse()
    .unwrap();
    let replayed = apply_effect(&before, &patch, &txn.to_string().parse().unwrap()).unwrap();
    let replayed_json: serde_json::Value =
        serde_json::from_str(&replayed.to_json_string()).unwrap();
    assert_eq!(replayed_json, stored[0].1);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn writer_first_create_conflict_rolls_back_the_previous_batch(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let (checkpoint, result) = import_behind_writer(&lake, &connect, ImportMode::Create).await;
    assert!(
        matches!(
            &result,
            Err(StoreError::Import(ImportError::IdExists { id, document }))
                if id.to_string() == "a" && *document == DocumentNumber::new(2)
        ),
        "{result:?}"
    );
    assert!(lake.body("z").await.is_none());
    assert_eq!((checkpoint.chunks, checkpoint.documents), (0, 0));
    assert_eq!(
        checkpoint.position(),
        liberty_store::SourcePosition::start()
    );
    assert_eq!(txn_log_count(&mut connection(&connect).await).await, 1);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn writer_first_missing_preserves_the_edit_and_checkpoints_the_skip(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let (checkpoint, result) =
        import_behind_writer(&lake, &connect, ImportMode::CreateIfNotExists).await;
    let ChunkReport::Committed(chunk) = result.unwrap() else {
        panic!("expected committed chunk");
    };
    assert_eq!((chunk.written, chunk.skipped.len()), (1, 1));
    assert_eq!(chunk.skipped[0].id.to_string(), "a");
    assert_eq!(chunk.skipped[0].document, DocumentNumber::new(2));
    assert_eq!(checkpoint, chunk.checkpoint);
    assert_eq!((checkpoint.chunks, checkpoint.documents), (1, 2));
    assert_eq!(checkpoint.position(), position(b"chunk"));
    let body: serde_json::Value = serde_json::from_str(&lake.body("z").await.unwrap()).unwrap();
    assert_eq!(body["_rev"], chunk.transaction.unwrap().to_string());
    assert_eq!(txn_log_count(&mut connection(&connect).await).await, 2);
}

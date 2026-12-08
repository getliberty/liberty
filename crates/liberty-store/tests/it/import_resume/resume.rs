//! Atomic checkpoints, resume skipping, prefix verification, listeners, and
//! job/dataset lifecycle guards.

use std::io::Cursor;

use liberty_core::AclMode;
use liberty_store::{
    ChunkReport, ImportError, ImportMode, Seq, SourceOffset, StoreError, read_ndjson,
};
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{connection, position, stored_bodies, txn_log_count, wait_sequenced};
use crate::fixture::{body, dataset, doc, source, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn checkpoint_commits_with_the_chunk(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();

    let mut conn = connection(&connect).await;
    sqlx::raw_sql(
        "CREATE FUNCTION fail_checkpoint_update() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           RAISE EXCEPTION 'injected crash after COPY before commit' USING ERRCODE = 'P0001';
         END $$;
         CREATE TRIGGER fail_checkpoint_update
           AFTER UPDATE ON public.import_jobs
           FOR EACH ROW EXECUTE FUNCTION fail_checkpoint_update();",
    )
    .execute(&mut conn)
    .await
    .unwrap();

    let err = store
        .import_chunk(
            &mut job,
            source(vec![doc("a", ""), doc("b", "")]),
            position(b"crashed-chunk"),
            "importer",
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Database(_)), "unexpected: {err}");
    assert_eq!(job.checkpoint.chunks, 0);
    assert_eq!(job.checkpoint.documents, 0);
    assert_eq!(job.checkpoint.source_offset, SourceOffset::new(0));

    assert_eq!(stored_bodies(&mut conn).await.len(), 0);
    assert_eq!(txn_log_count(&mut conn).await, 0);
    let resumed = store
        .import_job(&ds, ImportMode::Create, Some(job.id))
        .await
        .unwrap();
    assert_eq!(resumed.checkpoint.chunks, 0);
    assert_eq!(resumed.checkpoint.documents, 0);
    assert_eq!(resumed.checkpoint.source_offset, SourceOffset::new(0));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn resume_skips_committed_chunks(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let line1 = "{\"_id\":\"a\",\"_type\":\"t\",\"v\":1}\n";
    let line2 = "{\"_id\":\"b\",\"_type\":\"t\",\"v\":2}\n";
    let line3 = "{\"_id\":\"c\",\"_type\":\"t\",\"v\":3}\n";
    let full = format!("{line1}{line2}{line3}");

    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    let p1 = position(line1.as_bytes());
    let p2 = position(format!("{line1}{line2}").as_bytes());
    let p3 = position(full.as_bytes());

    let ChunkReport::Committed(c1) = store
        .import_chunk(&mut job, source(vec![body(line1)]), p1, "importer")
        .await
        .unwrap()
    else {
        panic!("chunk 1 must commit");
    };
    let ChunkReport::Committed(c2) = store
        .import_chunk(&mut job, source(vec![body(line2)]), p2, "importer")
        .await
        .unwrap()
    else {
        panic!("chunk 2 must commit");
    };

    let mut resumed = store
        .import_job(&ds, ImportMode::Create, Some(job.id))
        .await
        .unwrap();
    assert_eq!(resumed.checkpoint, job.checkpoint);
    assert!(matches!(
        store
            .import_chunk(&mut resumed, source(vec![body(line1)]), p1, "importer")
            .await
            .unwrap(),
        ChunkReport::AlreadyCommitted { .. }
    ));
    assert!(matches!(
        store
            .import_chunk(&mut resumed, source(vec![body(line2)]), p2, "importer")
            .await
            .unwrap(),
        ChunkReport::AlreadyCommitted { .. }
    ));
    let ChunkReport::Committed(c3) = store
        .import_chunk(&mut resumed, source(vec![body(line3)]), p3, "importer")
        .await
        .unwrap()
    else {
        panic!("chunk 3 must commit");
    };
    assert_eq!(resumed.checkpoint.chunks, 3);
    assert_eq!(resumed.checkpoint.documents, 3);

    let mut resumed2 = store
        .import_job(&ds, ImportMode::Create, Some(job.id))
        .await
        .unwrap();
    let (_, report) = store
        .import_next_chunk(&mut resumed2, read_ndjson(Cursor::new(full)), "importer")
        .await
        .unwrap();
    assert_eq!(report, ChunkReport::Exhausted);

    let mut conn = connection(&connect).await;
    assert_eq!(txn_log_count(&mut conn).await, 3);
    let stored = stored_bodies(&mut conn).await;
    assert_eq!(stored.len(), 3);
    assert_eq!(stored[0].1["_rev"], c1.transaction.unwrap().to_string());
    assert_eq!(stored[1].1["_rev"], c2.transaction.unwrap().to_string());
    assert_eq!(stored[2].1["_rev"], c3.transaction.unwrap().to_string());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn resume_with_another_prefix_is_refused(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let line1 = "{\"_id\":\"a\",\"_type\":\"t\",\"v\":1}\n";
    let different = "{\"_id\":\"a\",\"_type\":\"t\",\"v\":9}\n";
    assert_eq!(line1.len(), different.len());

    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    store
        .import_chunk(
            &mut job,
            source(vec![body(line1)]),
            position(line1.as_bytes()),
            "importer",
        )
        .await
        .unwrap();

    let mut resumed = store
        .import_job(&ds, ImportMode::Create, Some(job.id))
        .await
        .unwrap();
    let err = store
        .import_chunk(
            &mut resumed,
            source(vec![body(different)]),
            position(different.as_bytes()),
            "importer",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::Import(ImportError::PrefixMismatch { .. })),
        "expected PrefixMismatch, got {err}"
    );

    let err2 = store
        .import_next_chunk(
            &mut resumed,
            read_ndjson(Cursor::new(format!(
                "{different}{{\"_id\":\"b\",\"_type\":\"t\"}}\n"
            ))),
            "importer",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err2, StoreError::Import(ImportError::PrefixMismatch { .. })),
        "expected PrefixMismatch, got {err2}"
    );

    let mut conn = connection(&connect).await;
    assert_eq!(txn_log_count(&mut conn).await, 1);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn listeners_see_one_event_per_document(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();

    store
        .import_chunk(
            &mut job,
            source(vec![doc("a", r#","n":1"#), doc("b", r#","n":2"#)]),
            position(b"chunk1"),
            "importer",
        )
        .await
        .unwrap();
    store
        .import_chunk(
            &mut job,
            source(vec![doc("c", r#","n":3"#)]),
            position(b"chunk1chunk2"),
            "importer",
        )
        .await
        .unwrap();

    let mut conn = connection(&connect).await;
    wait_sequenced(&store, &mut conn, ds.id).await;

    let log = store.log_since(&ds, Seq::ORIGIN, 10).await.unwrap();
    assert_eq!(log.len(), 2, "one sequenced log entry per chunk");
    let event_ids: Vec<String> = log
        .iter()
        .flat_map(|entry| entry.documents.iter().map(|d| d.id.to_string()))
        .collect();
    assert_eq!(event_ids, ["a", "b", "c"]);
    for entry in &log {
        for doc in &entry.documents {
            assert!(doc.previous_rev.is_none());
            let effects: Value = serde_json::from_str(&doc.effects).unwrap();
            assert!(effects.get("apply").is_some());
            assert!(effects.get("revert").is_some());
        }
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn resume_refuses_mismatched_mode_finished_job_and_deleted_dataset(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();

    let mode_err = store
        .import_job(&ds, ImportMode::CreateOrReplace, Some(job.id))
        .await
        .unwrap_err();
    assert!(
        matches!(
            mode_err,
            StoreError::Import(ImportError::ModeMismatch { .. })
        ),
        "unexpected: {mode_err}"
    );

    store.finish_import_job(&job).await.unwrap();
    let fin_err = store
        .import_job(&ds, ImportMode::Create, Some(job.id))
        .await
        .unwrap_err();
    assert!(
        matches!(fin_err, StoreError::Import(ImportError::JobFinished { .. })),
        "unexpected: {fin_err}"
    );

    // Tombstoning the dataset refuses any subsequent chunk or new job.
    store.catalog().delete_dataset(&ds.scope).await.unwrap();
    let del_err = store
        .import_chunk(&mut job, source(vec![doc("a", "")]), position(b"a"), "imp")
        .await
        .unwrap_err();
    assert!(
        matches!(del_err, StoreError::DatasetNotFound(_)),
        "unexpected: {del_err}"
    );
}

//! Guard rails on chunk offsets, resume truncation, concurrent job updates,
//! chunk size limits, job lookup isolation, and projected `_.groups.*`
//! documents (never written by the bulk writer).

use std::io::Cursor;

use liberty_core::AclMode;
use liberty_store::{
    ChunkReport, DocumentNumber, ImportError, ImportJobId, ImportMode, ShapingFlags, StoreError,
    read_ndjson,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{connection, position, stored_bodies};
use crate::fixture::{body, dataset, doc, scope, source, store};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn non_advancing_and_truncated_offsets_are_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let line1 = "{\"_id\":\"a\",\"_type\":\"t\",\"v\":1}\n";
    let line2 = "{\"_id\":\"b\",\"_type\":\"t\",\"v\":2}\n";
    let p1 = position(line1.as_bytes());

    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    store
        .import_chunk(&mut job, source(vec![body(line1)]), p1, "importer")
        .await
        .unwrap();

    // Empty docs at the exact checkpoint offset cleanly report `Exhausted`.
    let exhausted = store
        .import_chunk(&mut job, source(vec![]), p1, "importer")
        .await
        .unwrap();
    assert_eq!(exhausted, ChunkReport::Exhausted);

    // Non-empty docs at the exact checkpoint offset (non-advancing) are refused.
    let same_err = store
        .import_chunk(&mut job, source(vec![body(line2)]), p1, "importer")
        .await
        .unwrap_err();
    assert!(
        matches!(
            same_err,
            StoreError::Import(ImportError::OffsetMismatch { .. })
        ),
        "expected OffsetMismatch on non-advancing offset, got {same_err}"
    );

    // Offset moving backwards is refused.
    let back_err = store
        .import_chunk(
            &mut job,
            source(vec![body(line2)]),
            position(&line1.as_bytes()[..5]),
            "importer",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            back_err,
            StoreError::Import(ImportError::OffsetMismatch { .. })
        ),
        "expected OffsetMismatch on backwards offset, got {back_err}"
    );

    // Truncated input on `import_next_chunk` resume is refused with `OffsetMismatch`.
    let mut resumed = store
        .import_job(&ds, ImportMode::Create, Some(job.id))
        .await
        .unwrap();
    let trunc_err = store
        .import_next_chunk(&mut resumed, read_ndjson(Cursor::new("")), "importer")
        .await
        .unwrap_err();
    assert!(
        matches!(
            trunc_err,
            StoreError::Import(ImportError::OffsetMismatch { .. })
        ),
        "expected OffsetMismatch on truncated resume, got {trunc_err}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn concurrent_job_update_chunk_too_large_and_job_not_found(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let other_scope = scope("p1", "d2");
    store
        .catalog()
        .create_dataset(&other_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let other_ds = store.dataset(&other_scope).await.unwrap();

    // Unknown job id -> JobNotFound.
    let unknown_id: ImportJobId = "01900000-0000-7000-8000-000000000001".parse().unwrap();
    let missing_err = store
        .import_job(&ds, ImportMode::Create, Some(unknown_id))
        .await
        .unwrap_err();
    assert!(
        matches!(
            missing_err,
            StoreError::Import(ImportError::JobNotFound { .. })
        ),
        "expected JobNotFound, got {missing_err}"
    );

    // Cross-dataset resume -> JobNotFound.
    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap()
        .with_chunk_bytes(40);
    let cross_err = store
        .import_job(&other_ds, ImportMode::Create, Some(job.id))
        .await
        .unwrap_err();
    assert!(
        matches!(
            cross_err,
            StoreError::Import(ImportError::JobNotFound { .. })
        ),
        "expected JobNotFound across datasets, got {cross_err}"
    );

    // Chunk exceeding `chunk_bytes` by more than one document -> ChunkTooLarge.
    let too_large = store
        .import_chunk(
            &mut job,
            source(vec![
                doc("d1", r#","pad":"01234567890123456789""#),
                doc("d2", r#","pad":"01234567890123456789""#),
            ]),
            position(b"oversized-chunk"),
            "importer",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            too_large,
            StoreError::Import(ImportError::ChunkTooLarge { .. })
        ),
        "expected ChunkTooLarge, got {too_large}"
    );

    // Concurrent writer advancing the same job -> ConcurrentJobUpdate on stale handle.
    let mut stale = job.clone().with_chunk_bytes(4096);
    let mut active = job.with_chunk_bytes(4096);
    store
        .import_chunk(
            &mut active,
            source(vec![doc("a", "")]),
            position(b"a"),
            "w1",
        )
        .await
        .unwrap();
    let conc_err = store
        .import_chunk(&mut stale, source(vec![doc("b", "")]), position(b"b"), "w2")
        .await
        .unwrap_err();
    assert!(
        matches!(
            conc_err,
            StoreError::Import(ImportError::ConcurrentJobUpdate {
                expected_chunks: 0,
                actual_chunks: 1,
                ..
            })
        ),
        "expected ConcurrentJobUpdate, got {conc_err}"
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn projected_group_documents_are_never_written(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let mut job = store
        .import_job(&ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap();
    let docs = vec![doc("a", ""), doc("_.groups.editors", r#","grants":[]"#)];
    let report = store
        .import_chunk(&mut job, source(docs), position(b"one"), "importer")
        .await
        .unwrap();
    let ChunkReport::Committed(chunk) = report else {
        panic!("expected a committed chunk, got {report:?}");
    };
    assert_eq!(chunk.written, 1);
    assert_eq!(chunk.projected.len(), 1);
    assert_eq!(chunk.projected[0].id.to_string(), "_.groups.editors");
    assert_eq!(chunk.projected[0].document, DocumentNumber::new(2));

    let only = vec![doc("_.groups.viewers", "")];
    let report = store
        .import_chunk(&mut job, source(only), position(b"onetwo"), "importer")
        .await
        .unwrap();
    let ChunkReport::Committed(chunk) = report else {
        panic!("a chunk of projected documents still commits its checkpoint: {report:?}");
    };
    assert_eq!((chunk.written, chunk.projected.len()), (0, 1));
    assert_eq!(job.checkpoint.documents, 3);
    let stored = stored_bodies(&mut connection(&connect).await).await;
    let ids: Vec<_> = stored.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["a"]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_resume_must_name_the_shaping_flags_the_job_started_with(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let started = ShapingFlags::new(["--skip-cross-dataset-references"]);
    let job = store
        .import_job_with(&ds, ImportMode::Create, &started, None)
        .await
        .unwrap();
    let other = ShapingFlags::new(["--allow-system-documents"]);
    let refused = store
        .import_job_with(&ds, ImportMode::Create, &other, Some(job.id))
        .await
        .unwrap_err();
    let StoreError::Import(ImportError::ShapingMismatch {
        started: stored,
        resumed,
        ..
    }) = &refused
    else {
        panic!("expected a shaping mismatch, got {refused}");
    };
    assert_eq!((stored, resumed), (&started, &other));
    assert!(
        refused
            .to_string()
            .contains("--skip-cross-dataset-references"),
        "{refused}"
    );
    assert!(matches!(
        store
            .import_job(&ds, ImportMode::Create, Some(job.id))
            .await,
        Err(StoreError::Import(ImportError::ShapingMismatch { .. }))
    ));
    store
        .import_job_with(&ds, ImportMode::Create, &started, Some(job.id))
        .await
        .unwrap();
}

//! Cross-mode invariants: given `_createdAt`/`_updatedAt` timestamps are kept
//! on every mode, and duplicate document ids across chunks (including across
//! resume) are refused. Concurrent commits cannot split a chunk across batches.

use liberty_core::AclMode;
use liberty_mutate::MutationErrorKind;
use liberty_store::{
    ActionBatch, ChunkReport, CommitBody, CommitError, CommitMode, CommitOutcome, CommitRequest,
    DocumentBody, ImportMode, StoreError,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{connection, large_first_document, position, stored_bodies};
use crate::commit::actions::flow::publish;
use crate::commit::fixture::{Lake, node, request};
use crate::fixture::{dataset, doc, source, store};
use crate::gate::{Gate, Lock};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn given_timestamps_are_kept_on_every_mode(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let ts = |id: &str, created: &str, updated: &str| {
        doc(
            id,
            &format!(r#","_createdAt":"{created}","_updatedAt":"{updated}""#),
        )
    };

    let mut create_job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    store
        .import_chunk(
            &mut create_job,
            source(vec![ts(
                "d-create",
                "2021-01-02T03:04:05Z",
                "2021-06-07T08:09:10Z",
            )]),
            position(b"1"),
            "importer",
        )
        .await
        .unwrap();

    let mut replace_job = store
        .import_job(&ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap();
    store
        .import_chunk(
            &mut replace_job,
            source(vec![
                ts("d-create", "2022-02-03T04:05:06Z", "2022-07-08T09:10:11Z"),
                ts("d-replace", "2023-03-04T05:06:07Z", "2023-08-09T10:11:12Z"),
            ]),
            position(b"2"),
            "importer",
        )
        .await
        .unwrap();

    let mut missing_job = store
        .import_job(&ds, ImportMode::CreateIfNotExists, None)
        .await
        .unwrap();
    store
        .import_chunk(
            &mut missing_job,
            source(vec![
                ts("d-replace", "2099-01-01T00:00:00Z", "2099-01-01T00:00:00Z"),
                ts("d-missing", "2024-04-05T06:07:08Z", "2024-09-10T11:12:13Z"),
            ]),
            position(b"3"),
            "importer",
        )
        .await
        .unwrap();

    let mut conn = connection(&connect).await;
    let stored = stored_bodies(&mut conn).await;
    let by_id = |id: &str| {
        let (_, v) = stored.iter().find(|(k, _)| k == id).unwrap();
        (
            v["_createdAt"].as_str().unwrap().to_owned(),
            v["_updatedAt"].as_str().unwrap().to_owned(),
        )
    };
    assert_eq!(
        by_id("d-create"),
        ("2022-02-03T04:05:06Z".into(), "2022-07-08T09:10:11Z".into())
    );
    assert_eq!(
        by_id("d-replace"),
        ("2023-03-04T05:06:07Z".into(), "2023-08-09T10:11:12Z".into())
    );
    assert_eq!(
        by_id("d-missing"),
        ("2024-04-05T06:07:08Z".into(), "2024-09-10T11:12:13Z".into())
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn duplicate_id_across_chunks_is_refused(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let mut job = store
        .import_job(&ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap();
    store
        .import_chunk(
            &mut job,
            source(vec![doc("dup", r#","v":1"#)]),
            position(b"chunk1"),
            "importer",
        )
        .await
        .unwrap();

    // Even after resuming, the earlier chunk's transaction id flags a repeat.
    let mut resumed = store
        .import_job(&ds, ImportMode::CreateOrReplace, Some(job.id))
        .await
        .unwrap();
    resumed.verify_prefix(position(b"chunk1")).unwrap();
    let err = store
        .import_chunk(
            &mut resumed,
            source(vec![doc("dup", r#","v":2"#)]),
            position(b"chunk1chunk2"),
            "importer",
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            StoreError::InvalidDocument { id, reason }
                if id == "dup" && reason.contains("more than once")
        ),
        "unexpected error: {err}"
    );
}

/// Which rows can still be locked while the first batch is in COPY.
async fn available_rows(lake: &Lake) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT id FROM public.documents WHERE dataset_id = $1 ORDER BY id FOR UPDATE SKIP LOCKED",
    )
    .bind(lake.ds.id)
    .fetch_all(&lake.db)
    .await
    .unwrap()
}

/// Pause the first COPY after conflict resolution. A real second node must
/// wait behind the importer until the entire chunk and its checkpoint commit.
async fn race_copy(
    lake: &Lake,
    connect: &PgConnectOptions,
    docs: Vec<DocumentBody>,
    competing: CommitRequest,
) -> Result<CommitOutcome, CommitError> {
    let count = docs.len();
    let mut job = lake
        .store
        .import_job(&lake.ds, ImportMode::CreateOrReplace, None)
        .await
        .unwrap();
    let gate = Gate::hold(connect, &lake.db, "documents").await;
    let importer = lake.store.clone();
    let import = tokio::spawn(async move {
        importer
            .import_chunk(&mut job, source(docs), position(b"chunk"), "importer")
            .await
    });
    let pid = Gate::waiter(&lake.db, Lock::Gate, || import.is_finished())
        .await
        .expect("COPY reached");
    Gate::disarm(&lake.db).await;
    let before = available_rows(lake).await;
    let writer = node(connect);
    let ds = lake.ds.clone();
    let write = tokio::spawn(async move { writer.commit(&ds, competing).await });
    let blocked = Gate::waiter(&lake.db, Lock::HeldBy(pid), || write.is_finished()).await;
    let after = available_rows(lake).await;
    gate.open().await;
    assert_eq!(
        before, after,
        "writer acquired rows needed by later batches"
    );
    let outcome = write.await.unwrap();
    let ChunkReport::Committed(chunk) = import.await.unwrap().unwrap() else {
        panic!("no chunk committed");
    };
    assert_eq!(chunk.written, count);
    assert_eq!(chunk.checkpoint.documents, count as u64);
    assert!(
        blocked.is_some(),
        "writer passed the paused COPY: {outcome:?}"
    );
    outcome
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn create_cannot_enter_the_import_copy_gap(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let create = request(
        "create",
        r#"[{"create":{"_id":"a","_type":"t"}}]"#,
        CommitMode::Commit,
    );
    let result = race_copy(&lake, &connect, vec![doc("a", "")], create).await;
    assert!(
        matches!(&result, Err(CommitError::Mutation(e)) if matches!(e.kind, MutationErrorKind::AlreadyExists)),
        "{result:?}"
    );
    assert_eq!(lake.rows("txn_log", "create").await, 0);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn publish_observes_the_later_import_batch(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "setup",
        r#"[{"create":{"_id":"drafts.a","_type":"t","n":1}}]"#,
    )
    .await
    .unwrap();
    let mut action = request("publish", "[]", CommitMode::Commit);
    action.body = CommitBody::Actions(ActionBatch::new(vec![publish("a", None)]));
    let docs = vec![large_first_document(), doc("drafts.a", r#","n":2"#)];
    race_copy(&lake, &connect, docs, action).await.unwrap();
    let published: serde_json::Value =
        serde_json::from_str(&lake.body("a").await.unwrap()).unwrap();
    assert_eq!(published["n"], 2);
    assert!(lake.body("drafts.a").await.is_none());
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn reverse_order_commit_waits_for_both_import_batches(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    lake.commit(
        "setup",
        r#"[{"create":{"_id":"a","_type":"t"}},{"create":{"_id":"z","_type":"t"}}]"#,
    )
    .await
    .unwrap();
    let deletes = request(
        "remove",
        r#"[{"delete":{"id":"a"}},{"delete":{"id":"z"}}]"#,
        CommitMode::Commit,
    );
    race_copy(
        &lake,
        &connect,
        vec![large_first_document(), doc("a", "")],
        deletes,
    )
    .await
    .unwrap();
    for id in ["a", "z"] {
        assert!(lake.body(id).await.is_none());
    }
}

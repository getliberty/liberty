//! Shared database helpers for chunked import integration tests.

use std::time::Duration;

use liberty_core::Sha256Hex;
use liberty_store::{
    Checkpoint, ChunkReport, CommitMode, CommitOutcome, DocumentBody, ImportMode, SourceOffset,
    SourcePosition, Store, StoreError,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection as _, PgConnection};

use crate::commit::fixture::{Lake, node, request};
use crate::fixture::{doc, source};
use crate::gate::{Gate, Lock};

pub(super) async fn connection(connect: &PgConnectOptions) -> PgConnection {
    PgConnection::connect_with(connect).await.unwrap()
}

pub(super) fn position(prefix_bytes: &[u8]) -> SourcePosition {
    SourcePosition {
        offset: SourceOffset::new(prefix_bytes.len() as u64),
        prefix_sha256: Sha256Hex::from_bytes(Sha256::digest(prefix_bytes).into()),
    }
}

pub(super) async fn stored_bodies(conn: &mut PgConnection) -> Vec<(String, Value)> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id, body::text FROM public.documents ORDER BY id")
            .fetch_all(conn)
            .await
            .unwrap();
    rows.into_iter()
        .map(|(id, text)| (id, serde_json::from_str(&text).unwrap()))
        .collect()
}

pub(super) async fn txn_log_count(conn: &mut PgConnection) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM public.txn_log")
        .fetch_one(conn)
        .await
        .unwrap()
}

pub(super) async fn wait_sequenced(store: &Store, conn: &mut PgConnection, ds: i32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let pending: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM public.txn_pending WHERE dataset_id = $1)
                  + (SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = $1)",
        )
        .bind(ds)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        if pending == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{pending} transaction(s) never sequenced (halted={})",
            store.halted_datasets()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Force the following document into a later COPY batch in the same chunk.
pub(super) fn large_first_document() -> DocumentBody {
    doc("z", &format!(r#","pad":"{}""#, "x".repeat(2 << 20)))
}

/// Pause a live create before its first insert. Observe the importer on
/// the dataset lock before releasing the writer. Both non-destructive
/// modes must then resolve the second batch against the committed edit.
pub(super) async fn import_behind_writer(
    lake: &Lake,
    connect: &PgConnectOptions,
    mode: ImportMode,
) -> (Checkpoint, Result<ChunkReport, StoreError>) {
    let mut job = lake.store.import_job(&lake.ds, mode, None).await.unwrap();
    let id = job.id;
    let docs = source(vec![large_first_document(), doc("a", r#","n":2"#)]);
    let gate = Gate::hold(connect, &lake.db, "documents").await;
    let editor = node(connect);
    let ds = lake.ds.clone();
    let create = request(
        "editor",
        r#"[{"create":{"_id":"a","_type":"t","n":1}}]"#,
        CommitMode::Commit,
    );
    let write = tokio::spawn(async move { editor.commit(&ds, create).await });
    Gate::waiter(&lake.db, Lock::Gate, || write.is_finished())
        .await
        .expect("editor reached its insert");
    Gate::disarm(&lake.db).await;
    let importer = lake.store.clone();
    let import = tokio::spawn(async move {
        importer
            .import_chunk(&mut job, docs, position(b"chunk"), "importer")
            .await
    });
    let waiting = Gate::waiter(&lake.db, Lock::Dataset(lake.ds.id), || import.is_finished()).await;
    gate.open().await;
    let commit = write.await.unwrap().unwrap();
    let result = import.await.unwrap();
    assert!(
        waiting.is_some(),
        "import passed the paused writer: {result:?}"
    );
    let CommitOutcome::Committed(receipt) = commit else {
        panic!("live write did not commit");
    };
    let body: Value = serde_json::from_str(&lake.body("a").await.unwrap()).unwrap();
    assert_eq!(body["n"], 1);
    assert_eq!(body["_rev"], receipt.txn().to_string());
    let resumed = lake
        .store
        .import_job(&lake.ds, mode, Some(id))
        .await
        .unwrap();
    (resumed.checkpoint, result)
}

//! Shared fixtures for store-level mirror integration tests.

use liberty_core::{AclMode, Timestamp};
use liberty_store::{
    DatasetHandle, MirrorBaselineDoc, MirrorConfigRow, MirrorOp, MirrorTxnInput, Store,
};

use crate::fixture;

pub(super) fn mirror_cfg() -> MirrorConfigRow {
    MirrorConfigRow {
        source_url: "https://src.example.test".to_owned(),
        source_dataset: "src".to_owned(),
        api_version: "v2025-02-19".to_owned(),
    }
}

pub(super) fn ts(raw: &str) -> Timestamp {
    raw.parse().unwrap()
}

pub(super) fn baseline_doc(id: &str, rev: &str, title: &str) -> MirrorBaselineDoc {
    baseline_doc_at(
        id,
        rev,
        title,
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z",
    )
}

pub(super) fn baseline_doc_at(
    id: &str,
    rev: &str,
    title: &str,
    created: &str,
    updated: &str,
) -> MirrorBaselineDoc {
    let json = format!(
        r#"{{"_id":"{id}","_type":"post","_rev":"{rev}","_createdAt":"{created}","_updatedAt":"{updated}","title":"{title}"}}"#
    );
    MirrorBaselineDoc {
        id: id.parse().unwrap(),
        doc_type: "post".to_owned(),
        rev: rev.parse().unwrap(),
        created_at: ts(created),
        updated_at: ts(updated),
        body: fixture::body(&json),
    }
}

pub(super) fn upsert_op(id: &str, rev: &str, prev: Option<&str>, title: &str) -> MirrorOp {
    let json = format!(
        r#"{{"_id":"{id}","_type":"post","_rev":"{rev}","_createdAt":"2026-01-01T00:00:00Z","_updatedAt":"2026-01-02T00:00:00Z","title":"{title}"}}"#
    );
    MirrorOp::Upsert {
        id: id.parse().unwrap(),
        doc_type: "post".to_owned(),
        rev: rev.parse().unwrap(),
        previous_rev: prev.map(|p| p.parse().unwrap()),
        created_at: ts("2026-01-01T00:00:00Z"),
        updated_at: ts("2026-01-02T00:00:00Z"),
        body: fixture::body(&json),
    }
}

pub(super) fn txn_input(
    txn: &str,
    event_id: &str,
    ops: Vec<MirrorOp>,
    assets_delta: i64,
    allow_overlap: bool,
) -> MirrorTxnInput {
    MirrorTxnInput {
        txn_id: txn.parse().unwrap(),
        committed_at: ts("2026-01-02T00:00:00Z"),
        last_event_id: event_id.to_owned(),
        ops,
        assets_synced_delta: assets_delta,
        allow_baseline_overlap: allow_overlap,
    }
}

pub(super) async fn setup_streaming(store: &Store) -> DatasetHandle {
    let ds = fixture::dataset(store, AclMode::Public).await;
    store
        .start_mirror_bootstrap(&ds, &mirror_cfg(), false)
        .await
        .unwrap();
    store
        .write_mirror_baseline_batch(&ds, vec![baseline_doc("doc-0", "r0", "baseline")])
        .await
        .unwrap();
    store.finish_mirror_baseline(&ds).await.unwrap();
    ds
}

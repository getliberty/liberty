//! Shared fixtures and database inspection helpers for tombstoned dataset purge
//! integration tests.

use std::num::NonZeroU32;
use std::time::Duration;

use liberty_core::{
    AclMode, AssetId, DatasetScope, EvaluationMemory, GcGrace, Limits, ProjectId, Sha1Hex,
    Sha256Hex, api_version,
};
use liberty_store::{
    ArrayKeys, Author, BlobClaim, CommitBody, CommitMode, CommitRequest, DatasetHandle,
    DatasetPurgeOptions, ManageCatalog, MutationBatch, NewBlob, NewProject, ReadAccess,
    ScopeIssuer, Store, WriteGrants,
};
use liberty_value::Value;
use sqlx::PgPool;

use super::super::tenancy::instance;
use crate::fixture::{body, scope, source};

pub(super) const DEADLINE: Duration = Limits::DEFAULT.assets.gc_delete_deadline;

pub(super) fn opts(batch_limit: u32) -> DatasetPurgeOptions {
    DatasetPurgeOptions {
        batch_limit: NonZeroU32::new(batch_limit).expect("non-zero batch"),
        gc_grace: GcGrace::DEFAULT,
    }
}

pub(super) async fn age_claims(raw: &PgPool, days: i32) {
    sqlx::query("UPDATE asset_claims SET last_claimed = now() - make_interval(days => $1)")
        .bind(days)
        .execute(raw)
        .await
        .unwrap();
}

pub(super) fn digests(n: u8) -> (Sha256Hex, Sha1Hex) {
    (Sha256Hex::from_bytes([n; 32]), Sha1Hex::from_bytes([n; 20]))
}

pub(super) async fn upload_blob(store: &Store, project: &ProjectId, n: u8) -> (Sha256Hex, Sha1Hex) {
    let (sha256, sha1) = digests(n);
    let blobs = store.catalog().asset_blobs();
    let blob = NewBlob {
        sha256,
        sha1,
        size: 1234,
        probe: None,
    };
    let claim = blobs.claim(project, &blob, DEADLINE).await.unwrap();
    if claim == BlobClaim::New {
        blobs.mark_stored(project, &sha256).await.unwrap();
    }
    (sha256, sha1)
}

pub(super) async fn import_image(store: &Store, ds: &DatasetHandle, sha1: Sha1Hex) {
    let id: AssetId = format!("image-{sha1}-10x20-png").parse().unwrap();
    let doc = body(&format!(
        r#"{{"_id":"{id}","_type":"sanity.imageAsset","sha1hash":"{sha1}","mimeType":"image/png","originalFilename":"photo.png"}}"#
    ));
    store.import(ds, source(vec![doc]), "u1").await.unwrap();
}

pub(super) async fn commit_create(store: &Store, ds: &DatasetHandle, id: &str, title: &str) {
    let raw =
        format!(r#"[{{"createOrReplace":{{"_id":"{id}","_type":"post","title":"{title}"}}}}]"#);
    let Value::Array(items) = Value::from_slice(raw.as_bytes()).unwrap() else {
        panic!("expected JSON array");
    };
    let batch = MutationBatch::decode(items).unwrap();
    store
        .commit(
            ds,
            CommitRequest {
                txn: format!("tx-{id}").parse().unwrap(),
                author: Author::new("u1"),
                mode: CommitMode::Commit,
                body: CommitBody::Mutations(batch),
                array_keys: ArrayKeys::default(),
                api_version: api_version!(2025, 2, 19),
                selection_memory: EvaluationMemory::split(64 << 20),
                write_grants: WriteGrants::allow_all(),
                selection_access: ReadAccess::All,
            },
        )
        .await
        .unwrap();
}

pub(super) async fn setup_project_and_dataset(
    store: &Store,
    project: &str,
    dataset_name: &str,
) -> (ProjectId, DatasetScope, DatasetHandle) {
    let project_id: ProjectId = project.parse().unwrap();
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            project_id.clone(),
            project.to_owned(),
        ))
        .await
        .unwrap();
    let ds_scope = scope(project, dataset_name);
    store
        .catalog()
        .create_dataset(&ds_scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    let handle = store.dataset(&ds_scope).await.unwrap();
    (project_id, ds_scope, handle)
}

pub(super) async fn tombstone(store: &Store, issuer: &ScopeIssuer, ds_scope: &DatasetScope) {
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(issuer, &mut tx).await;
    ManageCatalog::delete_dataset(&mut tx, &all, ds_scope)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

pub(super) async fn dataset_id_of(raw: &PgPool, project: &str, name: &str) -> i32 {
    sqlx::query_scalar(
        "SELECT dataset_id FROM datasets WHERE project_id = $1 AND name = $2 AND deleted_at IS NULL",
    )
    .bind(project)
    .bind(name)
    .fetch_one(raw)
    .await
    .unwrap()
}

pub(super) async fn count_for_dataset(raw: &PgPool, table: &str, ds_id: i32) -> i64 {
    let sql = match table {
        "documents" => "SELECT count(*) FROM documents WHERE dataset_id = $1",
        "txn_log" => "SELECT count(*) FROM txn_log WHERE dataset_id = $1",
        "txn_index" => "SELECT count(*) FROM txn_index WHERE dataset_id = $1",
        "txn_seq" => "SELECT count(*) FROM txn_seq WHERE dataset_id = $1",
        "txn_docs" => "SELECT count(*) FROM txn_docs WHERE dataset_id = $1",
        "txn_pending" => "SELECT count(*) FROM txn_pending WHERE dataset_id = $1",
        "history_snapshots" => "SELECT count(*) FROM history_snapshots WHERE dataset_id = $1",
        "history_retention" => "SELECT count(*) FROM history_retention WHERE dataset_id = $1",
        "release_schedules" => "SELECT count(*) FROM release_schedules WHERE dataset_id = $1",
        "dataset_history" => "SELECT count(*) FROM dataset_history WHERE dataset_id = $1",
        "datasets" => "SELECT count(*) FROM datasets WHERE dataset_id = $1",
        other => panic!("unexpected table {other}"),
    };
    sqlx::query_scalar(sql)
        .bind(ds_id)
        .fetch_one(raw)
        .await
        .unwrap()
}

pub(super) async fn insert_webhook(raw: &PgPool, id: &str, project: &str, dataset_name: &str) {
    sqlx::query(
        "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method, api_version, rule, created_by)
         VALUES ($1, $2, $3, $4, 'https://example.test/hook', 'POST', 'v2025-02-19', '{}'::json, 'u1')",
    )
    .bind(id)
    .bind(project)
    .bind(dataset_name)
    .bind(format!("Hook {id}"))
    .execute(raw)
    .await
    .unwrap();
}

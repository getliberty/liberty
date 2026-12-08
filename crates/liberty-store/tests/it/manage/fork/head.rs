//! Instant HEAD dataset fork tests: document/draft/asset copying, URL rewriting,
//! private ACL & `asset_access` inheritance, mirror-to-writable forks, and tenant isolation.

use std::time::Duration;

use liberty_core::{AclMode, DatasetName, DatasetScope, Sha1Hex, Sha256Hex};
use liberty_store::{
    AssetAccess, ForkDataset, ManageCatalog, MirrorConfigRow, NewBlob, NewDataset, StoreError,
};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{commit_and_sequence, doc_bodies};
use crate::fixture::{scope, store};
use crate::manage::tenancy::{instance, issuer, members, world};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn head_fork_copies_docs_rewrites_assets_and_inherits_private_acl(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "prod".parse().unwrap();
    let tgt_name: DatasetName = "staging".parse().unwrap();
    let src = DatasetScope {
        project: w.a1.clone(),
        dataset: src_name.clone(),
    };

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::create_dataset(
        &mut tx,
        &all,
        &NewDataset::new(&src, AclMode::Private, "u1"),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    store
        .catalog()
        .set_asset_access(&src, AssetAccess::Private)
        .await
        .unwrap();

    let sha1: Sha1Hex = "0123456789abcdef0123456789abcdef01234567".parse().unwrap();
    let sha256: Sha256Hex = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        .parse()
        .unwrap();
    store
        .catalog()
        .asset_blobs()
        .claim(
            &w.a1,
            &NewBlob {
                sha256,
                sha1,
                size: 42,
                probe: None,
            },
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    store
        .catalog()
        .asset_blobs()
        .mark_stored(&w.a1, &sha256)
        .await
        .unwrap();
    sqlx::query("UPDATE public.asset_claims SET last_claimed = '2020-01-01T00:00:00Z' WHERE project_id = $1")
        .bind(w.a1.as_str())
        .execute(&raw)
        .await
        .unwrap();

    let asset_id = format!("image-{sha1}-10x10-png");
    let mutations = format!(
        r#"[
          {{"create":{{"_id":"post-1","_type":"post","title":"Live"}}}},
          {{"create":{{"_id":"drafts.post-1","_type":"post","title":"Draft"}}}},
          {{"create":{{"_id":"{asset_id}","_type":"sanity.imageAsset","path":"images/{}/prod/{sha1}-10x10.png","url":"https://cdn.example.test/images/{}/prod/{sha1}-10x10.png","originalFilename":"cat.png","mimeType":"image/png"}}}}
        ]"#,
        w.a1, w.a1
    );
    commit_and_sequence(&store, &raw, &src, "tx-head-1", &mutations).await;

    let mut tx = store.manage().begin().await.unwrap();
    let forked = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &tgt_name,
            acl: None,
            description: Some("forked staging"),
            at: None,
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(forked.dataset.name, tgt_name);
    assert_eq!(forked.dataset.acl_mode, AclMode::Private);
    assert_eq!(forked.documents_copied, 3);
    assert_eq!(forked.assets_linked, 1);
    assert_eq!(forked.source_seq, None);

    let tgt_asset_access: String = sqlx::query_scalar(
        "SELECT asset_access FROM public.live_datasets WHERE project_id = $1 AND name = $2",
    )
    .bind(w.a1.as_str())
    .bind("staging")
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(tgt_asset_access, "private");

    let copied = doc_bodies(&raw, w.a1.as_str(), "staging").await;
    assert_eq!(copied.len(), 3);
    let asset_body = copied
        .iter()
        .find(|(id, _)| id == &asset_id)
        .unwrap()
        .1
        .as_str();
    assert!(asset_body.contains(&format!("images/{}/staging/{sha1}-10x10.png", w.a1)));
    assert!(!asset_body.contains(&format!("images/{}/prod/", w.a1)));

    let renewed_year: i32 = sqlx::query_scalar(
        "SELECT EXTRACT(YEAR FROM last_claimed)::int FROM public.asset_claims WHERE project_id = $1",
    )
    .bind(w.a1.as_str())
    .fetch_one(&raw)
    .await
    .unwrap();
    assert!(
        renewed_year >= 2025,
        "claim should be renewed, got {renewed_year}"
    );

    let tgt_scope = DatasetScope {
        project: w.a1.clone(),
        dataset: tgt_name,
    };
    commit_and_sequence(
        &store,
        &raw,
        &tgt_scope,
        "tx-tgt-1",
        r#"[{"patch":{"id":"post-1","set":{"title":"Edited in staging"}}}]"#,
    )
    .await;
    let src_post = doc_bodies(&raw, w.a1.as_str(), "prod").await;
    assert!(
        src_post
            .iter()
            .find(|(id, _)| id == "post-1")
            .unwrap()
            .1
            .contains("Live")
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn fork_of_mirrored_dataset_is_writable_and_respects_tenant_isolation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let issuer = issuer(&store);
    let w = world(&store, &issuer, &connect).await;
    let raw = PgPool::connect_with(connect.clone()).await.unwrap();
    let src_name: DatasetName = "replica".parse().unwrap();
    let tgt_name: DatasetName = "writable-fork".parse().unwrap();
    let src = scope(w.a1.as_ref(), "replica");

    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    ManageCatalog::create_dataset(&mut tx, &all, &NewDataset::new(&src, AclMode::Public, "u1"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let handle = store.dataset(&src).await.unwrap();
    store
        .start_mirror_bootstrap(
            &handle,
            &MirrorConfigRow {
                source_url: "https://upstream.example.test".to_owned(),
                source_dataset: "production".to_owned(),
                api_version: "v2025-02-19".to_owned(),
            },
            false,
        )
        .await
        .unwrap();
    store.finish_mirror_baseline(&handle).await.unwrap();

    let mut tx = store.manage().begin().await.unwrap();
    let b_only =
        ManageCatalog::resolve_scope(&issuer, &mut tx, &members(vec![], vec![w.b1.clone()]))
            .await
            .unwrap();
    let cross = ManageCatalog::fork_dataset(
        &mut tx,
        &b_only,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &tgt_name,
            acl: None,
            description: None,
            at: None,
            created_by: "u2",
        },
    )
    .await;
    assert!(
        matches!(cross, Err(StoreError::ProjectNotFound)),
        "{cross:?}"
    );

    let forked = ManageCatalog::fork_dataset(
        &mut tx,
        &all,
        &ForkDataset {
            project: &w.a1,
            source: &src_name,
            target: &tgt_name,
            acl: Some(AclMode::Private),
            description: None,
            at: None,
            created_by: "u1",
        },
    )
    .await
    .unwrap();
    assert_eq!(forked.dataset.acl_mode, AclMode::Private);
    let mirror = ManageCatalog::mirror_state(
        &mut tx,
        &all,
        &DatasetScope {
            project: w.a1.clone(),
            dataset: tgt_name.clone(),
        },
    )
    .await
    .unwrap();
    assert!(mirror.is_none());
    tx.commit().await.unwrap();

    commit_and_sequence(
        &store,
        &raw,
        &DatasetScope {
            project: w.a1,
            dataset: tgt_name,
        },
        "tx-write-fork",
        r#"[{"create":{"_id":"ok","_type":"post"}}]"#,
    )
    .await;
}

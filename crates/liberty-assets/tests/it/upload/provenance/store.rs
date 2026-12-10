//! Real PostgreSQL store verification that `create_if_missing` preserves
//! exported `_createdAt` and `_updatedAt` timestamps on provenance uploads (Q4).

use std::num::NonZeroUsize;
use std::sync::Arc;

use liberty_assets::{
    AssetError, AssetProvenance, ComputePool, DocumentsError, ExportedAssetFields, PublicCdnUrl,
    StoreAssetCatalog, StoreAssetDocuments, UploadService,
};
use liberty_core::{AclMode, AssetId, DatasetScope, Limits};
use liberty_store::{NewProject, Store, StoreOptions};
use liberty_value::Value;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{image_with_provenance, parse_object};
use crate::fakes::FakeBlobs;
use crate::upload::harness::{CDN, body, digests, document, text, uploader};
use crate::upload::png::noisy;

#[sqlx::test]
async fn store_commit_preserves_exported_timestamps(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let options = StoreOptions::TEST;
    let store = Store::from_pool(pool.connect_lazy_with(connect), options).expect("store");
    store.migrate().await.expect("migrate");
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "production".parse().unwrap(),
    };
    store
        .catalog()
        .upsert_project(&NewProject::in_default_organization(
            scope.project.clone(),
            "P1".to_owned(),
        ))
        .await
        .expect("create project");
    store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "admin")
        .await
        .expect("create dataset");
    let ds = store.dataset(&scope).await.expect("dataset handle");

    let blobs = FakeBlobs::memory().await;
    let compute = Arc::new(ComputePool::new(&Limits::DEFAULT, NonZeroUsize::MIN).unwrap());
    let service = UploadService::new(
        blobs,
        StoreAssetCatalog::new(store.clone()),
        StoreAssetDocuments::new(store),
        Arc::clone(&compute),
        PublicCdnUrl::new(CDN).unwrap(),
        Limits::DEFAULT,
    )
    .unwrap();

    let bytes = noisy(16, 12);
    let expected: AssetId = format!("image-{}-16x12-png", digests(&bytes).sha1)
        .parse()
        .unwrap();
    let fields = ExportedAssetFields::from_object(&parse_object(
        r#"{
            "_createdAt": "2022-01-02T03:04:05Z",
            "_updatedAt": "2023-06-07T08:09:10Z",
            "label": "archived",
            "altText": "preserved through postgres commit"
        }"#,
    ));
    let outcome = service
        .upload(
            &ds,
            image_with_provenance(AssetProvenance::exact(expected, fields)),
            body(bytes),
            &uploader(),
        )
        .await
        .unwrap();
    let (doc, is_new) = document(&outcome);
    assert!(is_new);
    assert_eq!(text(doc, "_createdAt"), "2022-01-02T03:04:05Z");
    assert_eq!(text(doc, "_updatedAt"), "2023-06-07T08:09:10Z");
    assert_eq!(text(doc, "label"), "archived");
    assert_eq!(text(doc, "altText"), "preserved through postgres commit");
    assert!(doc.get("_rev").and_then(Value::as_str).is_some());
    assert_eq!(compute.total_admitted(), 0);

    // Invalid exported `_createdAt` / `_updatedAt` are rejected cleanly by `StoreAssetDocuments`.
    for bad in [
        r#"{"_createdAt": "not-a-timestamp"}"#,
        r#"{"_updatedAt": 12345}"#,
    ] {
        let bad_bytes = noisy(12, 10);
        let bad_expected: AssetId = format!("image-{}-12x10-png", digests(&bad_bytes).sha1)
            .parse()
            .unwrap();
        let bad_fields = ExportedAssetFields::from_object(&parse_object(bad));
        let err = service
            .upload(
                &ds,
                image_with_provenance(AssetProvenance::exact(bad_expected, bad_fields)),
                body(bad_bytes),
                &uploader(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, AssetError::Documents(DocumentsError::Invalid(_))),
            "expected DocumentsError::Invalid for {bad}, got {err:?}"
        );
    }
}

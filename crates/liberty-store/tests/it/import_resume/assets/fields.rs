//! Staged `assets.json` entries (`Store::stage_asset_fields`,
//! `Store::lookup_asset_fields`, `Store::clear_asset_fields`) and cascade
//! removal on MD4 tombstoned-dataset purge.

use std::convert::Infallible;

use liberty_core::{AclMode, AssetFamily, Limits, Sha1Hex};
use liberty_store::{
    AssetFieldKey, DatasetPurgeOptions, ImportError, ImportMode, StagedAssetFields, StoreError,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{body, dataset, doc, source, store};
use crate::import_resume::harness::{connection, position};

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn asset_fields_stage_lookup_replace_and_clear(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();

    let img_key: AssetFieldKey = format!("image-{}", "a".repeat(40)).parse().unwrap();
    let file_key: AssetFieldKey = format!("file-{}", "b".repeat(40)).parse().unwrap();
    let missing_key = AssetFieldKey {
        family: AssetFamily::Image,
        sha1: Sha1Hex::from_bytes([0xff; 20]),
    };

    let entries = vec![
        Ok::<_, Infallible>(StagedAssetFields {
            key: img_key,
            fields: body(r#"{"title":"Hero","altText":"sunset","metadata":{"lqip":"data:x"}}"#),
        }),
        Ok(StagedAssetFields {
            key: file_key,
            fields: body(r#"{"originalFilename":"spec.pdf","label":"Spec"}"#),
        }),
    ];
    let staged = store.stage_asset_fields(&job, entries).await.unwrap();
    assert_eq!(staged, 2);

    let img = store
        .lookup_asset_fields(&job, img_key)
        .await
        .unwrap()
        .expect("image fields staged");
    assert_eq!(
        img.as_json(),
        r#"{"title":"Hero","altText":"sunset","metadata":{"lqip":"data:x"}}"#
    );
    let file = store
        .lookup_asset_fields(&job, file_key)
        .await
        .unwrap()
        .expect("file fields staged");
    assert_eq!(
        file.as_json(),
        r#"{"originalFilename":"spec.pdf","label":"Spec"}"#
    );
    assert!(
        store
            .lookup_asset_fields(&job, missing_key)
            .await
            .unwrap()
            .is_none()
    );

    let restaged = store
        .stage_asset_fields(
            &job,
            vec![Ok::<_, Infallible>(StagedAssetFields {
                key: img_key,
                fields: body(r#"{"title":"Updated"}"#),
            })],
        )
        .await
        .unwrap();
    assert_eq!(restaged, 1);
    assert_eq!(
        store
            .lookup_asset_fields(&job, img_key)
            .await
            .unwrap()
            .unwrap()
            .as_json(),
        r#"{"title":"Updated"}"#
    );
    assert!(
        store
            .lookup_asset_fields(&job, file_key)
            .await
            .unwrap()
            .is_none()
    );

    store.finish_import_job(&job).await.unwrap();
    let staged: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.import_asset_fields WHERE job_id::text = $1",
    )
    .bind(job.id.to_string())
    .fetch_one(&mut connection(&connect).await)
    .await
    .unwrap();
    assert_eq!(staged, 0, "finishing the job deletes its staged rows");
    assert!(matches!(
        store.lookup_asset_fields(&job, img_key).await,
        Err(StoreError::Import(ImportError::JobFinished { .. }))
    ));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn dataset_purge_removes_import_jobs_and_asset_fields(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let mut job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    store
        .import_chunk(
            &mut job,
            source(vec![doc("a", "")]),
            position(b"a"),
            "importer",
        )
        .await
        .unwrap();
    let img_key: AssetFieldKey = format!("image-{}", "c".repeat(40)).parse().unwrap();
    store
        .stage_asset_fields(
            &job,
            vec![Ok::<_, Infallible>(StagedAssetFields {
                key: img_key,
                fields: body(r#"{"title":"Gone With Dataset"}"#),
            })],
        )
        .await
        .unwrap();

    store.catalog().delete_dataset(&ds.scope).await.unwrap();
    loop {
        let report = store
            .purge_deleted_datasets_once(DatasetPurgeOptions::default())
            .await
            .unwrap();
        if !report.more_work {
            break;
        }
    }

    let mut conn = connection(&connect).await;
    let remaining: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.import_jobs),
                (SELECT count(*) FROM public.import_asset_fields)",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(remaining, (0, 0));
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn asset_fields_reject_duplicates_oversize_nul_and_guard_clear(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let job = store
        .import_job(&ds, ImportMode::Create, None)
        .await
        .unwrap();
    let k1: AssetFieldKey = format!("image-{}", "1".repeat(40)).parse().unwrap();
    let k2: AssetFieldKey = format!("image-{}", "2".repeat(40)).parse().unwrap();

    // 1. Intra-batch duplicate key -> DuplicateAssetField.
    let intra = store
        .stage_asset_fields(
            &job,
            vec![
                Ok::<_, Infallible>(StagedAssetFields {
                    key: k1,
                    fields: body(r#"{"title":"one"}"#),
                }),
                Ok(StagedAssetFields {
                    key: k1,
                    fields: body(r#"{"title":"two"}"#),
                }),
            ],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            intra,
            StoreError::Import(ImportError::DuplicateAssetField { key: Some(k) }) if k == k1
        ),
        "expected intra-batch DuplicateAssetField, got {intra}"
    );

    // 2. Cross-batch duplicate key (> 1 MiB first batch) -> DuplicateAssetField (not raw Database).
    let filler = "x".repeat((1 << 20) + 64);
    let cross = store
        .stage_asset_fields(
            &job,
            vec![
                Ok::<_, Infallible>(StagedAssetFields {
                    key: k1,
                    fields: body(&format!(r#"{{"title":"{filler}"}}"#)),
                }),
                Ok(StagedAssetFields {
                    key: k2,
                    fields: body(r#"{"title":"other"}"#),
                }),
                Ok(StagedAssetFields {
                    key: k1,
                    fields: body(r#"{"title":"repeat"}"#),
                }),
            ],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            cross,
            StoreError::Import(ImportError::DuplicateAssetField { .. })
        ),
        "expected cross-batch DuplicateAssetField, got {cross}"
    );

    // 3. Oversized fields (> ImportLimits::max_document_bytes) -> AssetFieldsTooLarge.
    let limit = usize::try_from(Limits::DEFAULT.import.max_document_bytes).unwrap();
    let huge = format!(r#"{{"pad":"{}"}}"#, "a".repeat(limit));
    let oversized = store
        .stage_asset_fields(
            &job,
            vec![Ok::<_, Infallible>(StagedAssetFields {
                key: k1,
                fields: body(&huge),
            })],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            oversized,
            StoreError::Import(ImportError::AssetFieldsTooLarge { key, .. }) if key == k1
        ),
        "expected AssetFieldsTooLarge, got {oversized}"
    );

    // 4. JSON-escaped `\u0000` in fields -> InvalidDocument.
    let nul = store
        .stage_asset_fields(
            &job,
            vec![Ok::<_, Infallible>(StagedAssetFields {
                key: k1,
                fields: body(r#"{"nested":{"text":"bad\u0000value"}}"#),
            })],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &nul,
            StoreError::InvalidDocument { reason, .. } if reason.contains("U+0000")
        ),
        "expected U+0000 rejection, got {nul}"
    );

    // 5. `clear_asset_fields` refuses a finished job and a deleted dataset.
    store.finish_import_job(&job).await.unwrap();
    let fin_clear = store.clear_asset_fields(&job).await.unwrap_err();
    assert!(
        matches!(
            fin_clear,
            StoreError::Import(ImportError::JobFinished { .. })
        ),
        "expected JobFinished from clear_asset_fields, got {fin_clear}"
    );
    store.catalog().delete_dataset(&ds.scope).await.unwrap();
    let del_clear = store.clear_asset_fields(&job).await.unwrap_err();
    assert!(
        matches!(del_clear, StoreError::DatasetNotFound(_)),
        "expected DatasetNotFound from clear_asset_fields, got {del_clear}"
    );
}

//! The asset ids an import's written documents point at
//! (`public.import_asset_refs`): recorded in each chunk's transaction,
//! answered for `--missing` (`Store::is_import_asset_referenced`) and, after
//! the uploads, by one anti-join (`Store::missing_import_assets`).

use std::convert::Infallible;
use std::num::NonZeroUsize;

use liberty_core::{AclMode, AssetId};
use liberty_store::{
    ChunkReport, DatasetHandle, ImportDocument, ImportError, ImportJob, ImportMode, Store,
    StoreError,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fixture::{dataset, doc, source, store};
use crate::import_resume::harness::{connection, position};

const TEN: NonZeroUsize = NonZeroUsize::new(10).unwrap();

fn asset(n: u8) -> AssetId {
    format!("image-{}-1x1-png", format!("{n:02x}").repeat(20))
        .parse()
        .unwrap()
}

fn pointing(id: &str, refs: &[AssetId]) -> ImportDocument {
    ImportDocument {
        body: doc(id, ""),
        asset_refs: refs.to_vec(),
    }
}

fn docs(docs: Vec<ImportDocument>) -> Vec<Result<ImportDocument, Infallible>> {
    docs.into_iter().map(Ok).collect()
}

async fn job(store: &Store, ds: &DatasetHandle, mode: ImportMode) -> ImportJob {
    store.import_job(ds, mode, None).await.unwrap()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn refs_of_written_documents_find_missing_assets(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let present = asset(3);
    store
        .import(
            &ds,
            source(vec![doc("keep", ""), doc(&present.to_string(), "")]),
            "seed",
        )
        .await
        .unwrap();
    let mut job = job(&store, &ds, ImportMode::CreateIfNotExists).await;
    let batch = vec![
        pointing("keep", &[asset(1)]),
        pointing("new", &[asset(2), present.clone(), asset(4), asset(2)]),
    ];
    let report = store
        .import_chunk(&mut job, docs(batch), position(b"one"), "importer")
        .await
        .unwrap();
    assert!(matches!(report, ChunkReport::Committed(_)), "{report:?}");

    assert!(
        !store
            .is_import_asset_referenced(&job, &asset(1))
            .await
            .unwrap(),
        "only the documents a chunk writes count (`--missing` skipped `keep`)"
    );
    assert!(
        store
            .is_import_asset_referenced(&job, &asset(2))
            .await
            .unwrap()
    );
    let referenced = store.referenced_import_assets(&job, 3).await.unwrap();
    assert_eq!(
        referenced.expect("no more than the limit"),
        [asset(2), present.clone(), asset(4)].into()
    );
    let referenced = store.referenced_import_assets(&job, 2).await.unwrap();
    assert_eq!(referenced, None, "too many to hold");
    store
        .record_failed_import_asset(&job, &asset(4))
        .await
        .unwrap();
    let missing = store.missing_import_assets(&job, TEN).await.unwrap();
    assert_eq!(missing.total, 1, "{missing:?}");
    assert_eq!(missing.first, vec![asset(2)]);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_rolled_back_chunk_records_no_refs(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    store
        .import(&ds, source(vec![doc("taken", "")]), "seed")
        .await
        .unwrap();
    let mut job = job(&store, &ds, ImportMode::Create).await;
    let batch = vec![pointing("fresh", &[asset(1)]), pointing("taken", &[])];
    let refused = store
        .import_chunk(&mut job, docs(batch), position(b"one"), "importer")
        .await
        .unwrap_err();
    assert!(
        matches!(refused, StoreError::Import(ImportError::IdExists { .. })),
        "{refused}"
    );
    assert!(
        !store
            .is_import_asset_referenced(&job, &asset(1))
            .await
            .unwrap()
    );
    assert_eq!(
        store.missing_import_assets(&job, TEN).await.unwrap().total,
        0
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_finished_job_answers_no_asset_lookup(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let job = job(&store, &ds, ImportMode::Create).await;
    store.finish_import_job(&job).await.unwrap();
    let key = format!("image-{}", "a".repeat(40)).parse().unwrap();
    let refused = store.lookup_asset_fields(&job, key).await.unwrap_err();
    assert!(
        matches!(refused, StoreError::Import(ImportError::JobFinished { .. })),
        "a second run must not upload with empty fields (review M5): {refused}"
    );
}

/// Old failure markers described a previous run. Upgrade must preserve the
/// reference and a later refusal on the old handle cannot hide it on resume.
#[sqlx::test(migrations = false)]
async fn historical_upload_failures_are_scoped_to_their_attempt(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut conn = connection(&connect).await;
    sqlx::migrate!("./migrations")
        .run_to(105, &mut conn)
        .await
        .unwrap();
    let store = store(pool, &connect);
    let ds = dataset(&store, AclMode::Public).await;
    let original_id = uuid::Uuid::now_v7();
    let empty_sha = [0u8; 32];
    sqlx::query(
        "INSERT INTO public.import_jobs (job_id, dataset_id, mode, prefix_sha256)
         VALUES ($1, $2, 'create', $3)",
    )
    .bind(original_id)
    .bind(ds.id)
    .bind(&empty_sha[..])
    .execute(&mut conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.import_asset_refs (job_id, asset_id, referenced, failed)
         VALUES ($1, $2, true, true), ($1, $3, true, false)",
    )
    .bind(original_id)
    .bind(asset(1).to_string())
    .bind(asset(2).to_string())
    .execute(&mut conn)
    .await
    .unwrap();
    store.migrate().await.unwrap();

    // Migration 0106 attributes the pre-upgrade failure to the original attempt (`job_id`).
    let migrated_attempt: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT failed_attempt FROM public.import_asset_refs WHERE job_id = $1 AND asset_id = $2",
    )
    .bind(original_id)
    .bind(asset(1).to_string())
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(migrated_attempt, Some(original_id));

    let resumed = store
        .import_job(
            &ds,
            ImportMode::Create,
            Some(original_id.to_string().parse().unwrap()),
        )
        .await
        .unwrap();
    let missing = store.missing_import_assets(&resumed, TEN).await.unwrap();
    assert_eq!(missing.first, [asset(1), asset(2)]);
    store
        .record_failed_import_asset(&resumed, &asset(1))
        .await
        .unwrap();
    let remaining = store.missing_import_assets(&resumed, TEN).await.unwrap();
    assert_eq!(remaining.first, [asset(2)]);
}

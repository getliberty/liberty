//! An import killed while it writes documents, or while it uploads assets,
//! resumes to what an uninterrupted run writes.

use std::io::Cursor;
use std::num::NonZeroUsize;

use liberty_assets::{BlobKey, BlobStore};
use liberty_core::AclMode;
use liberty_import::{
    ArchiveReader, Error, ImportOptions, ImportReport, ImportStatus, TargetAcl, import_archive,
    prepare_dataset,
};
use liberty_store::{DatasetHandle, ImportError, ImportJobId, ImportMode, StoreError};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixtures::{DiesAfter, docs, documents_with_images, export_tar, export_tar_with};
use crate::support::{Env, dataset, digests_of, env, options, sha1_of};

fn small_chunks() -> ImportOptions {
    let mut opts = options();
    opts.limits.chunk_bytes = 400;
    opts
}

pub(super) async fn interrupt(
    env: &Env,
    bytes: &[u8],
    entry: usize,
    opts: &ImportOptions,
) -> ImportJobId {
    let error = import_archive(
        &env.store,
        Some(&env.uploads),
        &env.ds,
        || {
            let dies = DiesAfter::halfway(bytes, entry);
            Ok(ArchiveReader::from_reader(dies, opts.limits))
        },
        opts,
    )
    .await
    .unwrap_err();
    let Error::Interrupted { job, .. } = error else {
        panic!("expected an interrupted job, got {error}");
    };
    job
}

async fn replay(
    env: &Env,
    ds: &DatasetHandle,
    bytes: &[u8],
    opts: &ImportOptions,
) -> liberty_import::Result<ImportReport> {
    import_archive(
        &env.store,
        Some(&env.uploads),
        ds,
        || {
            Ok(ArchiveReader::from_reader(
                Cursor::new(bytes.to_vec()),
                opts.limits,
            ))
        },
        opts,
    )
    .await
}

#[sqlx::test(migrations = false)]
async fn killed_import_resumes_to_the_same_dataset(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let mut source = docs("same");
    let count = source.len();
    let group = |id: &str| json!({"_id":id,"_type":"system.group"}).to_string();
    source.insert(0, group("_.groups.first"));
    source.push(group("_.groups.last"));
    let archive = export_tar(&source);
    let opts = small_chunks();
    let job = interrupt(&env, &archive, 0, &opts).await;
    let partial = env.documents_in(&env.ds).await.len();
    assert!(
        partial > 0 && partial < count,
        "{partial} documents committed before the kill"
    );
    let mut resume = opts.clone();
    resume.resume = Some(job);
    let report = replay(&env, &env.ds, &archive, &resume).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.job, job);
    assert_eq!(report.documents.read, source.len() as u64);
    assert_eq!(report.documents.already_committed, partial as u64);
    assert_eq!(
        report.documents.written + report.documents.already_committed,
        count as u64,
        "{report}"
    );
    let clean = dataset(&env.store, "clean").await;
    let straight = replay(&env, &clean, &archive, &opts).await.unwrap();
    assert_eq!(report.system_documents.projected.total, 2);
    assert_eq!(report.system_documents, straight.system_documents);
    assert_eq!(
        env.documents_in(&env.ds).await,
        env.documents_in(&clean).await
    );
}

#[sqlx::test(migrations = false)]
async fn resume_refuses_a_different_archive(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let mut opts = small_chunks();
    opts.resume = Some(interrupt(&env, &export_tar(&docs("first")), 0, &opts).await);
    let refused = replay(&env, &env.ds, &export_tar(&docs("other")), &opts)
        .await
        .unwrap_err();
    let Error::Interrupted { source, .. } = &refused else {
        panic!("expected the resumed job to stop, got {refused}");
    };
    assert!(
        matches!(
            source.as_ref(),
            Error::Store(StoreError::Import(ImportError::PrefixMismatch { .. }))
        ),
        "{refused}"
    );
}

#[sqlx::test(migrations = false)]
async fn missing_preserves_existing_rows_across_the_checkpoint(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let original = docs("kept");
    let existing = [original[0].clone(), original.last().unwrap().clone()];
    let seeded = replay(&env, &env.ds, &export_tar(&existing), &options())
        .await
        .unwrap();
    assert_eq!(seeded.documents.written, 2);

    let archive = export_tar(&docs("incoming"));
    let mut opts = small_chunks();
    opts.mode = ImportMode::CreateIfNotExists;
    opts.resume = Some(interrupt(&env, &archive, 0, &opts).await);
    let report = replay(&env, &env.ds, &archive, &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert!(report.to_string().contains("processed by earlier runs"));
    let counts = &report.documents;
    assert_eq!(
        counts.existing.total, 1,
        "only the suffix skip belongs to this run"
    );
    assert_eq!(
        counts.already_committed + counts.written + counts.existing.total,
        original.len() as u64
    );
    for row in existing {
        let doc: Value = serde_json::from_str(&row).unwrap();
        let id = doc["_id"].as_str().unwrap();
        assert_eq!(env.body(id).await.unwrap()["title"], doc["title"]);
        assert_eq!(env.transactions_of(id).await, 1);
    }
}

async fn assert_wrong_target(
    env: &Env,
    wrong: &DatasetHandle,
    archive: &[u8],
    opts: &ImportOptions,
) {
    let refused = replay(env, wrong, archive, opts).await.unwrap_err();
    assert!(
        matches!(refused, Error::Store(StoreError::Import(ImportError::JobNotFound { id })) if Some(id) == opts.resume),
        "{refused}"
    );
    assert_eq!(env.documents_in(wrong).await, []);
}

#[sqlx::test(migrations = false)]
async fn resume_refuses_a_recreated_target(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let archive = export_tar(&docs("original"));
    let mut opts = small_chunks();
    opts.resume = Some(interrupt(&env, &archive, 0, &opts).await);
    assert_ne!(env.documents_in(&env.ds).await, []);

    env.store
        .catalog()
        .delete_dataset(&env.ds.scope)
        .await
        .unwrap();
    let recreated = dataset(&env.store, env.ds.scope.dataset.as_str()).await;
    assert_ne!(env.ds.id, recreated.id);
    assert_wrong_target(&env, &recreated, &archive, &opts).await;
}

async fn verify_image(env: &Env, doc: &str, bytes: &[u8]) -> Value {
    let expected = digests_of(bytes);
    let id = format!("image-{}-1x1-png", expected.sha1);
    let source: Value = serde_json::from_str(doc).unwrap();
    let doc_id = source["_id"].as_str().unwrap();
    let stored = env.body(doc_id).await.unwrap();
    for key in ["_id", "_type", "_createdAt", "_updatedAt"] {
        assert_eq!(stored[key], source[key]);
    }
    assert_eq!(
        stored["image"]["asset"],
        json!({"_type":"reference","_ref":id})
    );
    let image = env.body(&id).await.unwrap();
    assert_eq!(image["_id"], id);
    assert_eq!(image["sha1hash"], expected.sha1.to_string());
    assert_eq!(env.transactions_of(&id).await, 1);
    assert_eq!(env.transactions_of(doc_id).await, 1);
    let blob = env
        .blobs
        .get(&BlobKey::blob(&expected.sha256), None)
        .await
        .unwrap()
        .into_bytes()
        .await
        .unwrap();
    assert_eq!(digests_of(&blob), expected);
    image
}

#[sqlx::test(migrations = false)]
async fn killed_during_the_asset_stage_resumes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let mut env = env(pool, connect).await;
    let mut scope = env.ds.scope.clone();
    scope.dataset = "fresh".parse().unwrap();
    let wrong = env.ds;
    env.ds = prepare_dataset(&env.store, &scope, TargetAcl::Unspecified, None)
        .await
        .unwrap()
        .handle;
    assert_eq!(env.ds.acl_mode, AclMode::Private);
    let (docs, files) = documents_with_images();
    let archive = export_tar_with(&docs, &files);
    let mut opts = options();
    opts.asset_concurrency = NonZeroUsize::MIN;
    // The tar starts with data.ndjson, then the images in source order.
    let job = interrupt(&env, &archive, 2, &opts).await;
    let committed = env.documents_in(&env.ds).await;
    assert_eq!(committed.len(), files.len(), "documents commit first");
    let first = verify_image(&env, &docs[0], &files[0].1).await;

    opts.resume = Some(job);
    assert_wrong_target(&env, &wrong, &archive, &opts).await;
    for (_, bytes) in &files {
        let id = format!("image-{}-1x1-png", sha1_of(bytes));
        assert!(env.body_in(&wrong, &id).await.is_none());
    }
    let report = replay(&env, &env.ds, &archive, &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.job, job);
    assert_eq!(report.documents.read, docs.len() as u64);
    assert_eq!(report.system_documents.skipped.get("_.retention"), Some(&1));
    assert_eq!(report.system_documents.projected.total, 1, "{report}");
    assert_eq!(
        report.documents.already_committed,
        files.len() as u64,
        "{report}"
    );
    assert_eq!(report.documents.written, 0);
    assert_eq!(
        (report.assets.created, report.assets.existing),
        (2, 1),
        "{report}"
    );
    assert_eq!(report.assets.failed.total, 0, "{report}");
    assert_eq!(env.documents_in(&env.ds).await, committed);
    assert_eq!(
        env.body(first["_id"].as_str().unwrap()).await.as_ref(),
        Some(&first),
        "the completed asset including its revision must survive"
    );
    for (doc, (_, bytes)) in docs.iter().zip(&files) {
        verify_image(&env, doc, bytes).await;
    }
}

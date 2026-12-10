//! A resume with other options that reshape documents is refused up
//! front, and the printed next steps work when followed (review I4).

use liberty_import::{
    CrossDatasetReferences, Error, ImportOptions, ImportStatus, MismatchedAssets,
};
use liberty_store::{ImportError, ImportJobId, ImportMode, StoreError};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support::{Env, Export, dataset, env, options, sha1_of};

/// `a` names dataset `exists`; after filler, `z` names `missing`.
fn cross_dataset_docs() -> Vec<String> {
    let cross = |dataset: &str| json!({"_ref": "x", "_type": "crossDatasetReference", "_dataset": dataset, "_projectId": "old"});
    let mut docs = vec![json!({"_id": "a", "_type": "t", "cross": cross("exists")}).to_string()];
    docs.extend(docs_n(40));
    docs.push(json!({"_id": "z", "_type": "t", "cross": cross("missing")}).to_string());
    docs
}

fn docs_n(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| json!({"_id": format!("fill-{i:03}"), "_type": "t"}).to_string())
        .collect()
}

#[sqlx::test(migrations = false)]
async fn the_cross_dataset_hint_works_and_a_reshaping_resume_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    dataset(&env.store, "exists").await;
    let export = Export::new(&cross_dataset_docs());
    let mut opts = options();
    opts.limits.chunk_bytes = 400;
    let stopped = env.import(export.path(), &opts).await.unwrap_err();
    let Error::Interrupted { job, .. } = &stopped else {
        panic!("expected an interrupted job, got {stopped}");
    };
    let hint = stopped.to_string();
    assert!(
        hint.contains("--skip-cross-dataset-references --replace"),
        "{hint}"
    );
    assert!(env.body("a").await.is_some(), "an earlier chunk committed");

    let mut resume = opts.clone();
    resume.resume = Some(*job);
    resume.cross_dataset_references = CrossDatasetReferences::Skip;
    let refused = env.import(export.path(), &resume).await.unwrap_err();
    assert!(
        matches!(
            &refused,
            Error::ResumeOptionsDiffer {
                source: StoreError::Import(ImportError::ShapingMismatch { .. })
            }
        ),
        "refused up front, before the prefix is read: {refused}"
    );
    let printed = refused.to_string();
    assert!(
        printed.contains("--skip-cross-dataset-references"),
        "{printed}"
    );
    assert!(printed.contains("--replace"), "{printed}");

    let mut fresh = opts.clone();
    fresh.mode = ImportMode::CreateOrReplace;
    fresh.cross_dataset_references = CrossDatasetReferences::Skip;
    let report = env.import(export.path(), &fresh).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert!(env.body("z").await.unwrap().get("cross").is_none());
}

#[sqlx::test(migrations = false)]
async fn the_id_mismatch_hint_works(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = env(pool, connect).await;
    let named = sha1_of(b"named bytes");
    let docs = [json!({"_id": "a", "_type": "t",
        "doc": {"_sanityAsset": format!("file@file://./files/{named}.txt")}})];
    let export = Export::new(&docs.map(|d| d.to_string())).asset(
        "files",
        &format!("{named}.txt"),
        b"other bytes",
    );
    let report = env.import(export.path(), &options()).await.unwrap();
    assert_eq!(report.status, ImportStatus::Failed);
    let printed = report.to_string();
    assert!(
        printed.contains("--rehash-mismatched-assets --replace"),
        "{printed}"
    );
    let mut follow = options();
    follow.mode = ImportMode::CreateOrReplace;
    follow.mismatched_assets = MismatchedAssets::Rehash;
    let report = env.import(export.path(), &follow).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    let computed = format!("file-{}-txt", sha1_of(b"other bytes"));
    assert_eq!(
        env.body("a").await.unwrap()["doc"]["asset"]["_ref"],
        computed.as_str()
    );
}

/// A short tar entry is a read error, even with both content opt-outs.
/// The upload must fail before persisting a rehashed partial asset.
#[sqlx::test(migrations = false)]
async fn rehash_refuses_truncated_asset_and_resumes_with_the_whole_file(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use super::fixtures::{export_tar_with, midpoint};

    let env = env(pool, connect).await;
    let bytes = b"first halfsecondhalf";
    let named = sha1_of(b"before processing");
    let name = format!("files/{named}.txt");
    let sha = sha1_of(bytes);
    let fields = json!({
        format!("file-{named}"): {"title": "different file"},
        format!("file-{sha}"): {"title": "downloaded file"},
    });
    let doc = json!({"_id":"a","_type":"post",
        "file":{"_sanityAsset":format!("file@file://./{name}")},
        "link":{"_type":"reference","_ref":format!("file-{named}-txt")}});
    let map = ("assets.json".to_owned(), fields.to_string().into_bytes());
    let archive = export_tar_with(&[doc.to_string()], &[map, (name, bytes.to_vec())]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.tar");
    std::fs::write(&path, &archive[..midpoint(&archive, 2)]).unwrap();
    let mut opts = options();
    opts.asset_concurrency = std::num::NonZeroUsize::MIN;
    opts.mismatched_assets = MismatchedAssets::Rehash;
    opts.failing_assets = liberty_import::FailingAssets::Allow;
    let result = env.import(&path, &opts).await;
    let partial = format!("file-{}-txt", sha1_of(&bytes[..bytes.len() / 2]));
    assert!(
        env.body(&partial).await.is_none(),
        "stored a partial asset: {result:?}"
    );
    assert!(env.body("a").await.is_none());
    let Err(Error::Interrupted { job, .. }) = result else {
        panic!("truncation must interrupt the job: {result:?}");
    };
    opts.resume = Some(job);
    std::fs::write(&path, archive).unwrap();
    let report = env.import(&path, &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.assets.created, 1);
    let whole = format!("file-{sha}-txt");
    assert_eq!(env.body(&whole).await.unwrap()["title"], "downloaded file");
    let post = env.body("a").await.unwrap();
    assert_eq!(post["file"]["asset"]["_ref"], whole);
    assert_eq!(post["link"]["_ref"], whole);
    assert_eq!(env.transactions_of(&whole).await, 1);
}

fn linked_post(name: &str) -> [String; 2] {
    [
        json!({"_id":"post", "_type":"post",
            "_createdAt":"2020-01-01T00:00:00Z", "_updatedAt":"2022-01-01T00:00:00Z",
            "author":{"_type":"reference","_ref":"author"},
            "file":{"_sanityAsset":format!("file@file://./files/{name}")}})
        .to_string(),
        json!({"_id":"author","_type":"author"}).to_string(),
    ]
}

enum Repair {
    WithoutMap,
    EmptyMap,
    RecoverMapAfterInterruption,
}

/// Only the asset failed. The committed post and its strong references
/// must survive recovery and the new upload must match a clean restore.
async fn repair_missing_file(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
    policy: MismatchedAssets,
    repair: Repair,
) {
    let env = env(pool, connect).await;
    let bytes = b"restored file";
    let sha = sha1_of(bytes);
    let name = format!("{sha}.txt");
    let asset = format!("file-{sha}-txt");
    let docs = linked_post(&name);
    let stale = json!({format!("file-{sha}"):{"title":"removed", "originalFilename":"old.txt"}});
    let broken = Export::new(&docs).assets_json(&stale.to_string());
    let mut opts = options();
    opts.mismatched_assets = policy;
    let failed = env.import(broken.path(), &opts).await.unwrap();
    assert_eq!(failed.status, ImportStatus::Failed, "{failed}");
    assert_eq!(failed.assets.failed.total, 1);
    let committed = env.body("post").await.unwrap();
    let source: serde_json::Value = serde_json::from_str(&docs[0]).unwrap();
    for field in ["_createdAt", "_updatedAt"] {
        assert_eq!(committed[field], source[field]);
    }
    assert_eq!(
        committed["author"],
        json!({"_type":"reference","_ref":"author"})
    );
    assert_eq!(committed["file"]["asset"]["_ref"], asset);
    assert!(env.body(&asset).await.is_none());

    let repaired = Export::new(&docs).asset("files", &name, bytes);
    let repaired = match repair {
        Repair::WithoutMap => repaired,
        Repair::EmptyMap => repaired.assets_json("{}"),
        Repair::RecoverMapAfterInterruption => {
            let archive = super::fixtures::export_tar_with(
                &docs,
                &[(format!("files/{name}"), bytes.to_vec())],
            );
            let mut resume = opts.clone();
            resume.resume = Some(failed.job);
            interrupt_repair(&env, &resume, &archive, &sha).await;
            let fields =
                json!({format!("file-{sha}"):{"title":"restored", "originalFilename":"final.txt"}});
            repaired.assets_json(&fields.to_string())
        }
    };
    compare_repair(&env, &repaired, opts, failed.job, &asset).await;
    if matches!(repair, Repair::RecoverMapAfterInterruption) {
        assert_eq!(env.body(&asset).await.unwrap()["title"], "restored");
    }
    assert_eq!(env.body("post").await.unwrap(), committed);
}

async fn interrupt_repair(env: &Env, opts: &ImportOptions, archive: &[u8], sha: &str) {
    let job = env
        .store
        .import_job_with(&env.ds, opts.mode, &opts.shaping(), opts.resume)
        .await
        .unwrap();
    let key = format!("file-{sha}").parse().unwrap();
    let staged = || env.store.lookup_asset_fields(&job, key);
    assert!(staged().await.unwrap().is_some());
    let interrupted = super::killed::interrupt(env, archive, 1, opts).await;
    assert_eq!(interrupted, job.id);
    assert!(staged().await.unwrap().is_none());
}

async fn compare_repair(
    env: &Env,
    repaired: &Export,
    mut opts: ImportOptions,
    job: ImportJobId,
    asset: &str,
) {
    let clean = dataset(&env.store, "clean").await;
    let straight = env
        .import_into(&clean, repaired.path(), &opts)
        .await
        .unwrap();
    assert_eq!(straight.status, ImportStatus::Complete, "{straight}");
    opts.resume = Some(job);
    let resumed = env.import(repaired.path(), &opts).await.unwrap();
    assert_eq!(resumed.status, ImportStatus::Complete, "{resumed}");
    assert_eq!(resumed.documents.already_committed, 2);
    let actual = env.body(asset).await.unwrap();
    let expected = env.body_in(&clean, asset).await.unwrap();
    for field in ["title", "originalFilename", "sha1hash", "size"] {
        assert_eq!(actual.get(field), expected.get(field), "{field}");
    }
}

#[sqlx::test(migrations = false)]
async fn repaired_asset_without_map_ignores_stale_fields(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    repair_missing_file(pool, connect, MismatchedAssets::Refuse, Repair::WithoutMap).await;
}

#[sqlx::test(migrations = false)]
async fn repaired_asset_with_empty_map_ignores_stale_fields_on_rehash(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    repair_missing_file(pool, connect, MismatchedAssets::Rehash, Repair::EmptyMap).await;
}

#[sqlx::test(migrations = false)]
async fn repaired_asset_uses_restored_fields_after_a_second_interruption(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    repair_missing_file(
        pool,
        connect,
        MismatchedAssets::Refuse,
        Repair::RecoverMapAfterInterruption,
    )
    .await;
}

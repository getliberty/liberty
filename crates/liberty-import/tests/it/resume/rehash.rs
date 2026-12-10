//! Invalid documents, conflicting uploads in one archive and recovery with a repaired archive.

use liberty_assets::{BlobKey, BlobStore};
use liberty_import::{
    Error, FailingAssets, ImportOptions, ImportStatus, InventoryError, MismatchedAssets,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixtures::export_tar_with;
use crate::support::{digests_of, env, options, sha1_of};

fn rehash_options() -> ImportOptions {
    let mut opts = options();
    opts.mismatched_assets = MismatchedAssets::Rehash;
    opts.failing_assets = FailingAssets::Allow;
    opts
}

fn post_with_file(named: &str) -> (String, String) {
    let path = format!("files/{named}.txt");
    let post = json!({"_id":"post", "_type":"post",
        "file":{"_sanityAsset":format!("file@file://./{path}")}});
    (post.to_string(), path)
}

#[sqlx::test(migrations = false)]
async fn conflicting_rehash_mappings_stop_before_content_and_allow_repair(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let named = sha1_of(b"source bytes");
    let (post, file) = post_with_file(&named);
    let docs = [post];
    let files = [
        (file.clone(), b"first".to_vec()),
        (file, b"second".to_vec()),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.tar");
    std::fs::write(&path, export_tar_with(&docs, &files)).unwrap();
    let mut opts = rehash_options();
    let err = env.import(&path, &opts).await.unwrap_err();
    let Error::Interrupted { job, source } = err else {
        panic!("expected an interrupted job: {err}");
    };
    assert!(
        matches!(source.as_ref(), Error::Inventory(InventoryError::DuplicateFile { id })
        if id.to_string() == format!("file-{named}-txt")),
        "{source}"
    );
    assert!(env.body("post").await.is_none());

    // Both uploads committed before the conflict. Reusing the retained file
    // on a new pass through the same job must not count as a duplicate.
    std::fs::write(&path, export_tar_with(&docs, &files[1..])).unwrap();
    opts.resume = Some(job);
    let report = env.import(&path, &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.assets.existing, 1);
    let retained = format!("file-{}-txt", sha1_of(&files[1].1));
    let post = env.body("post").await.unwrap();
    assert_eq!(post["file"]["asset"]["_ref"], retained);
    assert_eq!(env.transactions_of(&retained).await, 1);
}

#[sqlx::test(migrations = false)]
async fn rehash_validates_before_upload_and_resumes_after_repair(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let (post, file) = post_with_file(&sha1_of(b"source bytes"));
    let files = [(file, b"downloaded bytes".to_vec())];
    let actual = digests_of(&files[0].1);
    let blob = BlobKey::blob(&actual.sha256);
    let asset = format!("file-{}-txt", actual.sha1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.tar");
    let mut opts = rehash_options();

    for (bad, expected) in INVALID_LINES {
        let docs = [post.clone(), bad.to_owned()];
        std::fs::write(&path, export_tar_with(&docs, &files)).unwrap();
        let err = env.import(&path, &opts).await.unwrap_err();
        assert!(!err.to_string().contains("private=1"));
        let Error::Interrupted { job, source } = err else {
            panic!("expected an interrupted job: {err}");
        };
        assert!(expected(second_line_cause(&source)), "{source}");
        assert!(opts.resume.is_none_or(|id| id == job));
        opts.resume = Some(job);
        assert!(!env.blobs.contains(&blob).await.unwrap());
        assert!(env.body(&asset).await.is_none());
        assert!(env.body("post").await.is_none());
    }

    let skipped = json!({"_id":"_.retention.x", "_type":"system.retention",
        "file":{"_sanityAsset":"malformed"}})
    .to_string();
    std::fs::write(&path, export_tar_with(&[post, skipped], &files)).unwrap();
    let report = env.import(&path, &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.documents.read, 2);
    assert_eq!(report.system_documents.skipped["_.retention"], 1);
    assert_eq!(report.documents.written, 1);
    assert_eq!(report.documents.already_committed, 0);
    assert_eq!(report.assets.created, 1);
    assert_eq!(report.assets.rehashed.total, 1);
    assert_eq!(
        env.body("post").await.unwrap()["file"]["asset"]["_ref"],
        asset
    );
    assert_eq!(env.transactions_of(&asset).await, 1);
}

fn second_line_cause(error: &Error) -> &Error {
    match error {
        Error::InvalidDocument { line: 2, .. } => error,
        Error::Document {
            line: 2,
            id,
            source,
        } if id == "bad" => source,
        other => panic!("unexpected failure: {other}"),
    }
}

type InvalidLine = (&'static str, fn(&Error) -> bool);

const INVALID_LINES: [InvalidLine; 4] = [
    ("{", |e| matches!(e, Error::InvalidDocument { .. })),
    (
        r#"{"_id":"bad","_type":"post","file":{"_sanityAsset":"file@https://example.invalid/a?private=1"}}"#,
        |e| matches!(e, Error::RemoteAssetPointer { .. }),
    ),
    (
        r#"{"_id":"bad","_type":"post","file":{"_sanityAsset":"file@file://./files/bad"}}"#,
        |e| matches!(e, Error::InvalidAssetPointer { .. }),
    ),
    (
        r#"{"_id":"bad","_type":"post","link":{"_ref":"id","_dataset":"missing"}}"#,
        |e| matches!(e, Error::CrossDatasetTargetMissing { .. }),
    ),
];

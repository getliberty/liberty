//! Export section ordering across raw inspection, offline checks and native imports.

use std::io::Cursor;
use std::num::NonZeroUsize;

use liberty_assets::{BlobKey, BlobStore};
use liberty_import::{ArchiveReader, Error, ImportStatus, MismatchedAssets};
use liberty_store::ImportJobId;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tar::EntryType;

use super::fixtures::{Collected, FILE_SHA1, build_tar, default_limits, drain, gzip_bytes};
use crate::support::{digests_of, env, options, sha1_of};

fn reader(bytes: Vec<u8>) -> ArchiveReader {
    ArchiveReader::from_reader(Cursor::new(bytes), default_limits())
}

#[tokio::test]
async fn import_check_rejects_documents_after_asset_files() {
    let bytes = build_tar(&[
        (
            &format!("files/{FILE_SHA1}.pdf"),
            EntryType::Regular,
            b"file",
        ),
        (
            "data.ndjson",
            EntryType::Regular,
            br#"{"_id":"a","_type":"post"}"#,
        ),
    ]);
    let raw = drain(reader(bytes.clone())).unwrap();
    assert!(matches!(
        raw.as_slice(),
        [Collected::Asset(..), Collected::Doc(..)]
    ));
    let err = liberty_import::check_archive(reader(bytes), &[])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::EntryOutOfOrder { .. }), "{err}");
}

#[tokio::test]
async fn import_check_requires_document_header_even_for_empty_data() {
    let bytes = b"file";
    let sha = sha1_of(bytes);
    let name = format!("files/{sha}.txt");
    let file = (name.as_str(), EntryType::Regular, bytes.as_slice());
    let data = ("data.ndjson", EntryType::Regular, b"".as_slice());
    let map = json!({format!("file-{sha}"):{"title":"file"}}).to_string();
    let fields = ("assets.json", EntryType::Regular, map.as_bytes());
    for entries in [[file, data], [fields, data]] {
        let err = liberty_import::check_archive(reader(build_tar(&entries)), &[])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::EntryOutOfOrder { .. }), "{err}");
    }
    let report = liberty_import::check_archive(reader(build_tar(&[data, fields, file])), &[])
        .await
        .unwrap();
    assert!(!report.has_blockers(), "{report}");
    assert_eq!(report.asset_fields, 1);
    assert_eq!(report.asset_files, 1);
}

fn interrupted_job(err: Error) -> ImportJobId {
    let Error::Interrupted { job, source } = err else {
        panic!("expected an interrupted job: {err}");
    };
    assert!(
        matches!(source.as_ref(), Error::EntryOutOfOrder { entry, .. } if entry == "data.ndjson"),
        "{source}"
    );
    job
}

#[sqlx::test(migrations = false)]
async fn tar_requires_document_header_before_asset_upload(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.tar");
    let name = format!("files/{}.txt", sha1_of(b"named"));
    // A body larger than the reader queue requires cancellation on rejection.
    let large = vec![b'x'; 2 << 20];
    for (policy, bytes) in [
        (MismatchedAssets::Rehash, large.as_slice()),
        (MismatchedAssets::Refuse, b"named".as_slice()),
    ] {
        let mut opts = options();
        opts.mismatched_assets = policy;
        // A single upload cannot race ahead to discover the late document.
        opts.asset_concurrency = NonZeroUsize::MIN;
        let actual = digests_of(bytes);
        let id = format!("file-{}-txt", actual.sha1);
        let file = (name.as_str(), EntryType::Regular, bytes);
        let late = br#"{"_id":"late","_type":"post"}"#;
        let docs = ("data.ndjson", EntryType::Regular, late.as_slice());
        std::fs::write(&path, build_tar(&[file, docs])).unwrap();
        let err = env.import(&path, &opts).await.unwrap_err();
        let job = interrupted_job(err);
        assert!(env.body(&id).await.is_none());
        let key = BlobKey::blob(&actual.sha256);
        assert!(!env.blobs.contains(&key).await.unwrap());
        assert!(env.body("late").await.is_none());

        // The header, even with no document lines, makes this a valid export.
        let empty = ("data.ndjson", EntryType::Regular, b"".as_slice());
        std::fs::write(&path, build_tar(&[empty, file])).unwrap();
        opts.resume = Some(job);
        let report = env.import(&path, &opts).await.unwrap();
        assert_eq!(report.status, ImportStatus::Complete, "{report}");
        assert_eq!(report.assets.created, 1);
        assert_eq!(report.documents.read, 0);
        assert_eq!(env.transactions_of(&id).await, 1);
    }
}

#[sqlx::test(migrations = false)]
async fn metadata_before_documents_cannot_stage_fields_or_upload(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = env(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.tgz");
    let bytes = b"file";
    let sha = sha1_of(bytes);
    let name = format!("files/{sha}.txt");
    let fields = json!({format!("file-{sha}"):{"title":"early"}}).to_string();
    let file = (name.as_str(), EntryType::Regular, bytes.as_slice());
    let doc = br#"{"_id":"late","_type":"post"}"#;
    let data = ("data.ndjson", EntryType::Regular, doc.as_slice());
    let mut opts = options();
    opts.mismatched_assets = MismatchedAssets::Rehash;
    for entries in [
        [
            ("assets.json", EntryType::Regular, fields.as_bytes()),
            file,
            data,
        ],
        [
            ("assets.json", EntryType::Regular, b"{}".as_slice()),
            data,
            file,
        ],
    ] {
        std::fs::write(&path, gzip_bytes(&build_tar(&entries))).unwrap();
        let err = env.import(&path, &opts).await.unwrap_err();
        let job = interrupted_job(err);
        let job = env
            .store
            .import_job_with(&env.ds, opts.mode, &opts.shaping(), Some(job))
            .await
            .unwrap();
        let key = format!("file-{sha}").parse().unwrap();
        assert!(
            env.store
                .lookup_asset_fields(&job, key)
                .await
                .unwrap()
                .is_none()
        );
        assert!(env.body(&format!("file-{sha}-txt")).await.is_none());
        assert!(env.body("late").await.is_none());
        opts.resume = Some(job.id);
    }
}

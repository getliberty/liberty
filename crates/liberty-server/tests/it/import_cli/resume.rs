//! Separate CLI processes share only PostgreSQL, the archive and local blobs.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use liberty_assets::{BlobKey, ContentHasher};
use liberty_core::{AssetId, AssetKind};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{export, import_into, import_with_blobs, job_of, prepare, text, url_of};

struct File {
    bytes: &'static [u8],
    id: AssetId,
    blob: BlobKey,
}

impl File {
    fn new(bytes: &'static [u8]) -> Self {
        let mut hasher = ContentHasher::new(u64::MAX);
        hasher.update(bytes).unwrap();
        let digest = hasher.finish();
        Self {
            bytes,
            id: AssetId {
                kind: AssetKind::File,
                sha1: digest.sha1,
                extension: "txt".parse().unwrap(),
            },
            blob: BlobKey::blob(&digest.sha256),
        }
    }

    fn document(&self, id: &str) -> String {
        let pointer = format!("file@file://./files/{}", self.id.file_name());
        json!({"_id":id, "_type":"post", "attachment":{"_sanityAsset":pointer}}).to_string()
    }

    fn write(&self, dir: &Path) {
        fs::write(dir.join("files").join(self.id.file_name()), self.bytes).unwrap();
    }

    fn check(&self, dir: &Path) {
        assert_eq!(fs::read(dir.join(self.blob.as_str())).unwrap(), self.bytes);
    }
}

async fn documents(db: &sqlx::PgPool) -> BTreeMap<String, Value> {
    sqlx::query_as::<_, (String, String)>("SELECT id, body::text FROM public.documents")
        .fetch_all(db)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, body)| (id, serde_json::from_str(&body).unwrap()))
        .collect()
}

/// One upload completes, one asset needs repair and the remaining asset
/// belongs only to a document left alone by `--missing`.
fn archive() -> (tempfile::TempDir, [File; 3]) {
    let done = File::new(b"already uploaded");
    let absent = File::new(b"restore me");
    let skipped = File::new(b"unused");
    let docs = [
        done.document("first"),
        absent.document("drafts.first"),
        skipped.document("kept"),
    ];
    let dir = export(&docs.join("\n"));
    fs::create_dir(dir.path().join("files")).unwrap();
    for file in [&done, &skipped] {
        file.write(dir.path());
    }
    (dir, [done, absent, skipped])
}

pub(crate) const MISSING_BYTES: &[u8] = b"missing";

pub(crate) fn missing_asset() -> (tempfile::TempDir, String) {
    let absent = File::new(MISSING_BYTES);
    (export(&absent.document("a")), absent.id.file_name())
}

#[sqlx::test(migrations = false)]
async fn missing_recovers_assets_across_processes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url);
    let kept = export(r#"{"_id":"kept","_type":"post","title":"keep me"}"#);
    let seeded = import_into(&url, kept.path(), "p1", "seeded", &[]);
    assert!(seeded.status.success(), "{seeded:?}");
    let blobs = tempfile::tempdir().unwrap();
    let (dir, [done, absent, skipped]) = archive();
    let blob_url = url::Url::from_directory_path(blobs.path()).unwrap();
    let import = |flags: &[&str]| {
        import_with_blobs(&url, dir.path(), "p1", "seeded", blob_url.as_str(), flags)
    };
    let failed = import(&["--missing"]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let report = text(&failed.stdout);
    assert!(report.contains(&absent.id.file_name()), "{report}");
    let job = job_of(&report);
    done.check(blobs.path());
    let db = pool.connect_lazy_with(connect);
    let before = documents(&db).await;
    assert_eq!(before["kept"]["title"], "keep me");
    assert_eq!(
        before["drafts.first"]["attachment"]["asset"]["_ref"],
        absent.id.to_string()
    );
    assert!(before.contains_key(&done.id.to_string()));
    assert!(!before.contains_key(&absent.id.to_string()));

    absent.write(dir.path());
    let args = ["--missing", "--resume", &job];
    let restored = import(&args);
    assert!(restored.status.success(), "{restored:?}");
    let report = text(&restored.stdout);
    for expected in [
        "0 written, 3 processed by earlier runs",
        "1 created, 1 already present",
        "1 not uploaded",
    ] {
        assert!(report.contains(expected), "{report}");
    }
    for file in [&done, &absent] {
        file.check(blobs.path());
    }
    let unused = blobs.path().join(skipped.blob.as_str());
    assert!(!unused.try_exists().unwrap());
    let mut after = documents(&db).await;
    assert!(after.remove(&absent.id.to_string()).is_some());
    assert_eq!(
        after, before,
        "all prior documents must keep their revisions"
    );
    let closed = import(&args);
    assert!(
        !closed.status.success() && text(&closed.stderr).contains("already finished"),
        "{closed:?}"
    );
}

#[test]
fn import_check_reconciles_unreferenced_source_assets_offline() {
    let dir = export(r#"{"_id":"a","_type":"post"}"#);
    let list = tempfile::tempdir().unwrap();
    let path = list.path().join("assets.ndjson");
    let file = File::new(b"unused but required");
    fs::write(&path, json!({"_id":file.id.to_string()}).to_string()).unwrap();
    let check = || inventory_check(dir.path(), &path);
    let missing = check();
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(
        text(&missing.stdout).contains(&file.id.to_string()),
        "{missing:?}"
    );
    fs::create_dir(dir.path().join("files")).unwrap();
    file.write(dir.path());
    let verified = check();
    assert!(verified.status.success(), "{verified:?}");
    assert!(
        text(&verified.stdout).contains("verified: 1"),
        "{verified:?}"
    );
    fs::write(&path, "{\"_id\":\"private-value\"}").unwrap();
    let invalid = check();
    assert_eq!(invalid.status.code(), Some(1));
    assert_eq!(invalid.stdout, b"");
    assert!(text(&invalid.stderr).contains("line 1"), "{invalid:?}");
    assert!(!text(&invalid.stderr).contains("private-value"));
}

fn inventory_check(source: &Path, inventory: &Path) -> std::process::Output {
    super::check_command(source)
        .arg("--asset-inventory")
        .arg(inventory)
        .output()
        .unwrap()
}

#[test]
fn import_check_equal_totals_do_not_mask_substitutions_corruption_or_duplicate_fields() {
    let dir = export(r#"{"_id":"a","_type":"post"}"#);
    let list = tempfile::tempdir().unwrap();
    let path = list.path().join("assets.ndjson");
    let expected = File::new(b"original");
    let extra = File::new(b"unrelated");
    fs::write(&path, json!({"_id":expected.id.to_string()}).to_string()).unwrap();
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    extra.write(dir.path());
    let replaced = inventory_check(dir.path(), &path);
    assert_eq!(replaced.status.code(), Some(1));
    let report = text(&replaced.stdout);
    for id in [&extra.id, &expected.id] {
        assert!(report.contains(&id.to_string()), "{report}");
    }

    fs::rename(
        files.join(extra.id.file_name()),
        files.join(expected.id.file_name()),
    )
    .unwrap();
    let corrupt = inventory_check(dir.path(), &path);
    assert_eq!(corrupt.status.code(), Some(1));
    let report = text(&corrupt.stdout);
    assert!(
        report.contains("verified: 0") && report.contains("asset SHA-1 mismatches: 1"),
        "{report}"
    );

    expected.write(dir.path());
    let key = format!("file-{}", expected.id.sha1);
    fs::write(
        dir.path().join("assets.json"),
        format!(r#"{{"{key}":{{}},"{key}":{{}}}}"#),
    )
    .unwrap();
    let duplicate = inventory_check(dir.path(), &path);
    assert_eq!(duplicate.status.code(), Some(1));
    assert_eq!(duplicate.stdout, b"");
    assert!(
        text(&duplicate.stderr).contains("duplicate assets.json key"),
        "{duplicate:?}"
    );
}

#[test]
fn import_check_reconciles_metadata_by_downloaded_digest_and_family() {
    let dir = export(r#"{"_id":"a","_type":"post"}"#);
    let list = tempfile::tempdir().unwrap();
    let path = list.path().join("assets.ndjson");
    let file = File::new(b"original");
    fs::write(&path, json!({"_id":file.id.to_string()}).to_string()).unwrap();
    fs::create_dir(dir.path().join("files")).unwrap();
    file.write(dir.path());
    let check = |key: &str| {
        fs::write(
            dir.path().join("assets.json"),
            json!({key: {"title":"private-caption"}}).to_string(),
        )
        .unwrap();
        inventory_check(dir.path(), &path)
    };
    let other = File::new(b"other");
    let stale = format!("file-{}", other.id.sha1);
    let wrong_family = format!("image-{}", file.id.sha1);
    for key in [&stale, &wrong_family] {
        let orphan = check(key);
        assert_eq!(orphan.status.code(), Some(1), "{orphan:?}");
        let report = text(&orphan.stdout);
        assert!(
            report.contains("metadata without matching files: 1") && report.contains(key),
            "{report}"
        );
        assert!(!report.contains("private-caption"));
    }
    let correct = check(&format!("file-{}", file.id.sha1));
    assert!(correct.status.success(), "{correct:?}");

    // The export keys metadata by the downloaded bytes, even if a stale
    // file name independently blocks preflight.
    fs::write(dir.path().join("files").join(file.id.file_name()), b"other").unwrap();
    let mismatch = check(&stale);
    assert_eq!(mismatch.status.code(), Some(1), "{mismatch:?}");
    let report = text(&mismatch.stdout);
    assert!(report.contains("asset SHA-1 mismatches: 1"), "{report}");
    assert!(
        !report.contains("metadata without matching files: 1"),
        "{report}"
    );
}

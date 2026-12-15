//! `liberty import` end to end through the built binary: flags, the
//! printed report, and the exit code (plan M6-I1). The access mode of
//! the target dataset, read anonymously over HTTP: `import_acl`.

mod inventory;
mod resume;
mod shadow;

pub(crate) use crate::cli::harness::url_of;
use crate::cli::harness::{command, run, run_checked, seed};
pub(crate) use resume::{MISSING_BYTES, missing_asset};

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub(crate) fn prepare(url: &str) {
    run_checked(url, &["migrate"], None);
    seed(url, "p1", "seeded");
}

/// The job a failed report names in its `--resume <job>` line.
pub(crate) fn job_of(report: &str) -> String {
    let (_, after) = report
        .split_once("--resume ")
        .unwrap_or_else(|| panic!("the report names a job: {report}"));
    after
        .split(|c: char| c == '`' || c.is_whitespace())
        .next()
        .expect("a job id after `--resume`")
        .to_owned()
}

/// An extracted export directory holding `ndjson`.
pub(crate) fn export(ndjson: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("data.ndjson"), ndjson).unwrap();
    dir
}

fn import(url: &str, dir: &Path, project: &str, extra: &[&str]) -> Output {
    import_into(url, dir, project, "imported", extra)
}

pub(crate) fn import_into(
    url: &str,
    dir: &Path,
    project: &str,
    dataset: &str,
    extra: &[&str],
) -> Output {
    import_with_blobs(url, dir, project, dataset, "memory://", extra)
}

fn import_with_blobs(
    url: &str,
    dir: &Path,
    project: &str,
    dataset: &str,
    blobs: &str,
    extra: &[&str],
) -> Output {
    let source = dir.to_str().unwrap();
    let mut args = vec!["import", source, "--project", project, "--dataset", dataset];
    args.extend([
        "--blob-url",
        blobs,
        "--public-cdn-url",
        "https://cdn.example.test",
    ]);
    args.extend(extra);
    run(url, &args)
}

pub(crate) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[sqlx::test(migrations = false)]
async fn import_cli_imports_an_export_into_a_new_dataset(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url);
    let dir = export(
        "{\"_id\":\"a\",\"_type\":\"t\",\"_createdAt\":\"2020-01-01T00:00:00Z\",\"_updatedAt\":\"2020-01-02T00:00:00Z\"}\n\
         {\"_id\":\"_.groups.x\",\"_type\":\"system.group\"}\n",
    );
    let wrong = import(&url, &dir.path().join("absent"), "p1", &[]);
    assert!(!wrong.status.success(), "{wrong:?}");
    let out = import(&url, dir.path(), "p1", &["--asset-concurrency", "1"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout.contains("created dataset p1.imported (access mode private)"),
        "a wrong path created nothing, so this run creates the dataset: {stdout}"
    );
    assert!(stdout.contains("p1.imported: complete"), "{stdout}");
    assert!(stdout.contains("1 written"), "{stdout}");
    assert!(
        stdout.contains("system.group documents not imported"),
        "{stdout}"
    );

    let again = import(&url, dir.path(), "p1", &["--replace"]);
    assert!(again.status.success(), "{again:?}");
}

#[sqlx::test(migrations = false)]
async fn import_cli_exits_non_zero_with_next_steps(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    run_checked(&url, &["migrate"], None);
    let dir = export("{\"_id\":\"a\",\"_type\":\"t\"}\n");
    let missing = import(&url, dir.path(), "nope", &[]);
    assert!(!missing.status.success());
    let stderr = text(&missing.stderr);
    assert!(stderr.contains("project `nope` does not exist"), "{stderr}");

    seed(&url, "p1", "seeded");
    let (pointing, name) = missing_asset();
    let failed = import(&url, pointing.path(), "p1", &[]);
    assert!(!failed.status.success(), "{failed:?}");
    let stdout = text(&failed.stdout);
    assert!(stdout.contains("FAILED"), "{stdout}");
    assert!(stdout.contains(&format!("files/{name}")), "{stdout}");
    assert!(stdout.contains("--resume"), "{stdout}");
    assert!(stdout.contains("--allow-failing-assets"), "{stdout}");
}

fn check_command(source: &Path) -> Command {
    let mut command = command(&["import-check"]);
    command.arg(source)
        // Neither service can be configured from these values. Even an
        // archive containing assets must be readable before provisioning.
        .env("LIBERTY_DATABASE_URL", "invalid")
        .env("LIBERTY_BLOB_URL", "invalid");
    command
}

fn check_archive(source: &Path) -> Output {
    check_command(source).output().expect("run import-check")
}

#[test]
fn import_check_reads_assets_and_documents_without_storage() {
    let host = liberty_wire::hosts::SANITY_CDN_SUFFIXES[0];
    let dir = export(&format!(
        r#"{{"_id":"a","_type":"post","url":"https://{host}/images/p/d/picture.png"}}"#,
    ));
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    // The million-a SHA-1 test vector spans many archive chunks.
    let sha1 = "34aa973cd4c4daa4f61eeb2bdbad27316534016f";
    let file = files.join(format!("{sha1}.txt"));
    let mut bytes = vec![b'a'; 1_000_000];
    fs::write(&file, &bytes).unwrap();
    let out = check_archive(dir.path());
    assert!(out.status.success(), "{out:?}");
    let report = text(&out.stdout);
    for expected in [
        "document lines read: 1",
        "asset files: 1",
        "literal CDN URLs left unchanged: 1",
        "blob storage",
    ] {
        assert!(report.contains(expected), "missing {expected} in {report}");
    }

    *bytes.last_mut().unwrap() = b'b';
    fs::write(file, bytes).unwrap();
    let corrupt = check_archive(dir.path());
    assert_eq!(corrupt.status.code(), Some(1), "{corrupt:?}");
    let report = text(&corrupt.stdout);
    assert!(report.contains("asset SHA-1 mismatches: 1"), "{report}");
    assert!(report.contains(sha1), "{report}");
}

#[test]
fn import_check_lists_unsupported_definitions_before_any_write() {
    let dir = export(concat!(
        "{\"_id\":\"_.releases.launch\",\"_type\":\"system.release\"}\n",
        "{\"_id\":\"_.variants.x\",\"_type\":\"system.variant\"}\n",
        "{\"_id\":\"_.internal.doc\",\"_type\":\"internal\"}\n"
    ));
    let out = check_archive(&dir.path().join("data.ndjson"));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let report = text(&out.stdout);
    for expected in ["_.releases.launch", "_.variants.x", "_.internal"] {
        assert!(report.contains(expected), "missing {expected} in {report}");
    }
    assert!(!report.contains("--resume"), "{report}");
}

#[test]
fn import_check_reports_remote_documents_without_echoing_urls() {
    let dir = export(concat!(
        "{\"_id\":\"a\",\"_type\":\"post\",\"hero\":{\"_sanityAsset\":\"image@https://example.invalid/a?key=private-value\"}}\n",
        "{\"_id\":\"_.releases.after\",\"_type\":\"system.release\"}\n"
    ));
    let out = check_archive(dir.path());
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let report = text(&out.stdout);
    assert!(
        report.contains("remote `_sanityAsset`") && report.contains("_.releases.after"),
        "{report}"
    );
    assert!(report.contains("line 1"), "{report}");
    assert!(!report.contains("private-value") && !text(&out.stderr).contains("private-value"));
}

#[test]
fn import_check_rejects_unreadable_input_after_valid_content() {
    let dir = export("{\"_id\":\"a\",\"_type\":\"post\"}\n{\n");
    let out = check_archive(dir.path());
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(&out.stderr).contains("line 2"), "{out:?}");
    assert!(
        out.stdout.is_empty(),
        "partial report on failed read: {out:?}"
    );
}

#[test]
fn import_check_keeps_malformed_pointer_values_out_of_diagnostics() {
    for pointer in [
        "bad@https://example.invalid/a?key=private-value",
        "file@file://./files/private-value",
    ] {
        let dir = export(&format!(
            r#"{{"_id":"a","_type":"post","hero":{{"_sanityAsset":"{pointer}"}}}}"#
        ));
        let out = check_archive(dir.path());
        assert_eq!(out.status.code(), Some(1));
        assert!(text(&out.stderr).contains("hero"));
        for stream in [&out.stdout, &out.stderr] {
            assert!(!text(stream).contains("private-value"));
        }
    }
}

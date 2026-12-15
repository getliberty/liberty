//! Offline document reconciliation through the actual binary. No storage credentials.

use std::fs;
use std::process::Output;

use super::{check_command, export, text};

const POST: &str = r#"{"_id":"a","_type":"post","_rev":"rev-a"}"#;
const DRAFT: &str = r#"{"_id":"drafts.a","_type":"post","_rev":"rev-d"}"#;
const VERSION: &str = r#"{"_id":"versions.release.a","_type":"post","_rev":"rev-v"}"#;

fn check(archive: &[&str], inventory: &[&str]) -> Output {
    let dir = export(&archive.join("\n"));
    let source = tempfile::tempdir().unwrap();
    let documents = source.path().join("documents.ndjson");
    let assets = source.path().join("assets.ndjson");
    fs::write(&documents, inventory.join("\n")).unwrap();
    fs::write(&assets, "").unwrap();
    check_command(dir.path())
        .arg("--document-inventory")
        .arg(documents)
        .arg("--asset-inventory")
        .arg(assets)
        .output()
        .unwrap()
}

#[test]
fn import_check_document_inventory_covers_variants_in_any_order() {
    let out = check(
        &[
            VERSION,
            r#"{"_id":"_.groups.members"}"#,
            r#"{"_id":"_.private","_type":"system.internal"}"#,
            POST,
            r#"{"_id":"file-a","_type":"sanity.fileAsset"}"#,
            DRAFT,
        ],
        &[
            DRAFT,
            r#"{"_type":"post","_rev":"rev-a","_id":"a","extra":"private-value"}"#,
            VERSION,
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let report = text(&out.stdout);
    assert!(
        report.contains("source document IDs: 3, verified: 3"),
        "{report}"
    );
    assert!(
        report.contains("source asset IDs: 0, verified: 0"),
        "{report}"
    );
    assert!(!report.contains("private-value"));
}

#[test]
fn import_check_document_inventory_equal_counts_do_not_hide_changes() {
    let out = check(
        &[
            r#"{"_id":"a","_type":"post","_rev":"private-revision"}"#,
            r#"{"_id":"drafts.b","_type":"post","_rev":"rev-d"}"#,
            r#"{"_id":"versions.release.a","_type":"private-type","_rev":"rev-v"}"#,
        ],
        &[POST, DRAFT, VERSION],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let report = text(&out.stdout);
    for expected in [
        "source document IDs: 3, verified: 0",
        "source documents missing from export: 1",
        "archive documents missing from source inventory: 1",
        "document revision mismatches: 1",
        "document type mismatches: 1",
        "drafts.a",
        "drafts.b",
        "versions.release.a",
    ] {
        assert!(report.contains(expected), "{report}");
    }
    assert!(!report.contains("private-"));
}

#[test]
fn import_check_document_inventory_rejects_repeated_ids_in_both_inputs() {
    for (archive, source) in [
        (vec![POST], vec![POST, POST]),
        (vec![DRAFT, POST, DRAFT], vec![DRAFT, POST]),
        (vec![DRAFT, POST, DRAFT], vec![POST]),
    ] {
        let out = check(&archive, &source);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(text(&out.stderr).contains("duplicate"), "{out:?}");
        assert_eq!(out.stdout, b"");
    }
}

#[test]
fn import_check_document_inventory_refuses_private_invalid_or_out_of_scope_rows() {
    for invalid in [
        r#"{"_id":"bad private-value","_type":"post","_rev":"r"}"#,
        r#"{"_id":"a","_type":"post","_rev":"bad private-value"}"#,
        r#"{"_id":"a","_type":"private-value"}"#,
        r#"{"_id":"a","_type":"","_rev":"private-value"}"#,
        r#"{"_id":"_.groups.x","_type":"system.group","_rev":"private-value"}"#,
        r#"{"_id":"_.releases.r","_type":"system.release","_rev":"private-value"}"#,
        r#"{"_id":"asset","_type":"sanity.imageAsset","_rev":"private-value"}"#,
        r#"["a","post","private-value"]"#,
    ] {
        let out = check(&[POST], &[VERSION, invalid]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(out.stdout, b"");
        let error = text(&out.stderr);
        assert!(error.contains("line 2"), "{error}");
        assert!(!error.contains("private-value"), "{error}");
    }
    let missing_rev = check(&[r#"{"_id":"a","_type":"post"}"#], &[POST]);
    assert_eq!(missing_rev.status.code(), Some(1));
    assert!(
        text(&missing_rev.stderr).contains("line 1"),
        "{missing_rev:?}"
    );
}

#[test]
fn import_check_document_inventory_cannot_be_satisfied_by_reference_cleanup() {
    // Cleanup infers a type for _ref objects. An inventory must match the
    // exported identity before that transformation.
    let out = check(
        &[r#"{"_id":"a","_ref":"b","_rev":"r"}"#],
        &[r#"{"_id":"a","_type":"reference","_rev":"r"}"#],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(&out.stderr).contains("archive line 1"), "{out:?}");
    assert_eq!(out.stdout, b"");
}

#[test]
fn import_check_document_inventory_needs_no_asset_list_and_detects_extras() {
    let dir = export(&[POST, DRAFT].join("\n"));
    let source = export(POST);
    let out = check_command(dir.path())
        .arg("--document-inventory")
        .arg(source.path().join("data.ndjson"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let report = text(&out.stdout);
    assert!(
        report.contains("source document IDs: 1, verified: 1"),
        "{report}"
    );
    assert!(report.contains("drafts.a"), "{report}");
}

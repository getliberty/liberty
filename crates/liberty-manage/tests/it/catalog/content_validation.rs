//! Validation classification and rejection tests for Content MCP write commands.

use liberty_manage::{Validate, ValidationError, content};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub(super) const VALIDATED: &[&str] = &[
    "groq.explain",
    "document.create",
    "document.patch",
    "document.replace",
    "version.create",
    "document.discard",
    "document.publish",
    "document.unpublish",
    "document.delete",
    "release.edit",
    "release.schedule",
];

pub(super) const TYPED_ONLY: &[&str] = &[
    "document.get",
    "groq.query",
    "release.create",
    "release.publish",
    "release.unschedule",
    "release.archive",
    "release.unarchive",
    "release.delete",
];

pub(super) const ALLOWED_RAW_STRINGS: &[(&str, &str)] = &[
    ("document.get", "id"),
    ("groq.query", "query"),
    ("groq.query", "perspective"),
    ("release.create", "releaseId"),
    ("release.publish", "releaseId"),
    ("release.publish", "ifRevisionID"),
    ("release.unschedule", "releaseId"),
    ("release.unschedule", "ifRevisionID"),
    ("release.archive", "releaseId"),
    ("release.archive", "ifRevisionID"),
    ("release.unarchive", "releaseId"),
    ("release.unarchive", "ifRevisionID"),
    ("release.delete", "releaseId"),
    ("release.delete", "ifRevisionID"),
];

fn rejects<C: Validate + DeserializeOwned>(name: &str, raw: Value, expected_field: &str) {
    let cmd: C = serde_json::from_value(raw)
        .unwrap_or_else(|err| panic!("{name}: failed to deserialize invalid test input: {err}"));
    let err = cmd.validate().expect_err(&format!(
        "{name}: expected validation error for `{expected_field}`"
    ));
    let ValidationError::Field { field, .. } = err else {
        panic!("{name}: expected ValidationError::Field, got {err:?}");
    };
    assert_eq!(field, expected_field, "{name}: wrong field rejected");
}

#[test]
fn every_validated_content_command_rejects_invalid_input() {
    rejects::<content::Explain>(
        "groq.explain",
        json!({"project": "p1", "dataset": "d1", "query": "   "}),
        "query",
    );
    rejects::<content::DocumentCreate>(
        "document.create",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a", "attributes": {"_id": "a", "_type": "post"}}),
        "attributes",
    );
    rejects::<content::DocumentPatch>(
        "document.patch",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a", "draftId": "drafts.a", "patch": {}}),
        "patch",
    );
    rejects::<content::DocumentReplace>(
        "document.replace",
        json!({"project": "p1", "dataset": "d1", "document": {"_id": "a", "_type": "post"}}),
        "document",
    );
    rejects::<content::VersionCreate>(
        "version.create",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a"}),
        "document",
    );
    rejects::<content::DocumentDiscard>(
        "document.discard",
        json!({"project": "p1", "dataset": "d1", "draftId": "a"}),
        "draftId",
    );
    rejects::<content::DocumentPublish>(
        "document.publish",
        json!({"project": "p1", "dataset": "d1", "publishedId": "drafts.a", "draftId": "drafts.a"}),
        "publishedId",
    );
    rejects::<content::DocumentUnpublish>(
        "document.unpublish",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a"}),
        "draftId",
    );
    rejects::<content::DocumentDelete>(
        "document.delete",
        json!({"project": "p1", "dataset": "d1", "publishedId": "a", "includeDrafts": ["a"]}),
        "includeDrafts",
    );
    rejects::<content::ReleaseEdit>(
        "release.edit",
        json!({"project": "p1", "dataset": "d1", "releaseId": "r1", "patch": {}}),
        "patch",
    );
    rejects::<content::ReleaseSchedule>(
        "release.schedule",
        json!({"project": "p1", "dataset": "d1", "releaseId": "r1", "publishAt": "not-a-timestamp"}),
        "publishAt",
    );
}

#[test]
fn draft_and_version_writes_reject_client_supplied_system_fields() {
    rejects::<content::DocumentCreate>(
        "document.create _system",
        json!({
            "project": "p1",
            "dataset": "d1",
            "publishedId": "post-1",
            "attributes": {
                "_id": "versions.r1.post-1",
                "_type": "post",
                "_system": {"delete": true}
            }
        }),
        "attributes",
    );
    rejects::<content::VersionCreate>(
        "version.create _system",
        json!({
            "project": "p1",
            "dataset": "d1",
            "publishedId": "post-1",
            "document": {
                "_id": "versions.r1.post-1",
                "_type": "post",
                "_system": {"delete": true}
            }
        }),
        "document",
    );
    rejects::<content::DocumentReplace>(
        "document.replace _system",
        json!({
            "project": "p1",
            "dataset": "d1",
            "document": {
                "_id": "versions.r1.post-1",
                "_type": "post",
                "_system": {"delete": true}
            }
        }),
        "document",
    );
}

#[test]
fn document_patch_rejects_system_paths_across_all_patch_operations() {
    let malicious_patches = [
        ("set dotted", json!({"set": {"_system.delete": true}})),
        ("set whole", json!({"set": {"_system": {"delete": true}}})),
        (
            "set single-quoted",
            json!({"set": {"'_system'.delete": true}}),
        ),
        (
            "set bracket-quoted",
            json!({"set": {"['_system'].delete": true}}),
        ),
        ("set union", json!({"set": {"[_system, title]": true}})),
        ("set recursive root", json!({"set": {"..delete": true}})),
        (
            "set constraint root",
            json!({"set": {r#"[_type == "post"]._system.delete"#: true}}),
        ),
        (
            "setIfMissing",
            json!({"setIfMissing": {"_system.delete": true}}),
        ),
        ("unset whole", json!({"unset": ["_system"]})),
        ("unset dotted", json!({"unset": ["_system.delete"]})),
        ("inc", json!({"inc": {"_system.count": 1}})),
        ("dec", json!({"dec": {"_system.count": 1}})),
        (
            "insert after",
            json!({"insert": {"after": "_system.variants[-1]", "items": [{}]}}),
        ),
        (
            "insert before",
            json!({"insert": {"before": "_system.variants[0]", "items": [{}]}}),
        ),
        (
            "insert replace",
            json!({"insert": {"replace": "_system.variants[0]", "items": [{}]}}),
        ),
        (
            "diffMatchPatch",
            json!({"diffMatchPatch": {"_system.note": "@@ -1,1 +1,1 @@\n-a\n+b\n"}}),
        ),
    ];
    for (label, patch) in malicious_patches {
        rejects::<content::DocumentPatch>(
            label,
            json!({
                "project": "p1",
                "dataset": "d1",
                "publishedId": "post-1",
                "versionId": "versions.r1.post-1",
                "patch": patch,
            }),
            "patch",
        );
    }
}

#[test]
fn legitimate_draft_writes_and_unpublish_pass_validation() {
    let valid_create: content::DocumentCreate = serde_json::from_value(json!({
        "project": "p1",
        "dataset": "d1",
        "publishedId": "post-1",
        "attributes": {"_id": "drafts.post-1", "_type": "post", "title": "Hello"}
    }))
    .unwrap();
    assert!(valid_create.validate().is_ok());

    let valid_patch: content::DocumentPatch = serde_json::from_value(json!({
        "project": "p1",
        "dataset": "d1",
        "publishedId": "post-1",
        "draftId": "drafts.post-1",
        "patch": {
            "set": {"title": "Updated", "body..text": "nested"},
            "setIfMissing": {"views": 0},
            "unset": ["obsolete"],
            "inc": {"views": 1},
            "dec": {"retries": 1},
            "insert": {"after": "tags[-1]", "items": ["news"]},
            "diffMatchPatch": {"summary": "@@ -1,1 +1,1 @@\n-a\n+b\n"}
        }
    }))
    .unwrap();
    assert!(valid_patch.validate().is_ok());

    let valid_unpublish: content::DocumentUnpublish = serde_json::from_value(json!({
        "project": "p1",
        "dataset": "d1",
        "publishedId": "post-1",
        "versionId": "versions.r1.post-1"
    }))
    .unwrap();
    assert!(valid_unpublish.validate().is_ok());
}

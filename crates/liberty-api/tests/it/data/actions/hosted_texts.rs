//! The 400 and 403 texts of `/data/actions` as the hosted API words them
//! (oracle `document-actions`, `version-discard`, `version-create-existing`):
//! which wire field named a wrong id, and both spellings of the target id.
//! The refused purge is in `grants_write::actions`.

use http::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::act;
use crate::data::lake::{server, store};

fn bad_request(description: &str) -> Value {
    json!({"error": {"description": description, "type": "httpBadRequest"}})
}

/// Each action alone, refused as the fixture recorded it.
#[sqlx::test]
async fn a_wrong_id_names_its_wire_field(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (action, text) in [
        // `document-actions`: a published id where a draft or version is due.
        (
            json!({"actionType": "sanity.action.document.create", "publishedId": "post1",
                "attributes": {"_id": "post1", "_type": "post"}, "ifExists": "fail"}),
            "action index 0: \"attributes._id\" must be prefixed with either \"drafts.\" or \"versions.{bundleId}\"",
        ),
        (
            json!({"actionType": "sanity.action.document.replaceDraft", "publishedId": "post2",
                "attributes": {"_id": "post2", "_type": "post"}}),
            "action index 0: \"attributes._id\" must be prefixed with either \"drafts.\" or \"versions.{bundleId}\"",
        ),
        // `version-discard`.
        (
            json!({"actionType": "sanity.action.document.version.discard",
                "versionId": "doc123", "purge": false}),
            "action index 0: \"versionId\" must be prefixed with either \"drafts.\" or \"versions.{bundleId}\"",
        ),
        // `version-create-existing`: another document's version.
        (
            json!({"actionType": "sanity.action.document.version.create", "publishedId": "pub123",
                "document": {"_id": "versions.release456.other", "_type": "post"}}),
            "action index 0: \"document._id\" must be of the form \"drafts.{publishedId}\" or \"versions.{bundleId}.{publishedId}\"",
        ),
    ] {
        let (status, answer) = act(&server, "t", json!([action])).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer, bad_request(text), "{action}");
    }
}

/// `document-actions` (OQ-8): `draftId` and `versionId` together, even when
/// equal, at the index of the action.
#[sqlx::test]
async fn draft_id_and_version_id_together_are_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let server = server(store(pool, &connect, &[]).await).await;
    let ok = json!({"actionType": "sanity.action.document.create", "publishedId": "a",
        "attributes": {"_id": "drafts.a", "_type": "post"}, "ifExists": "fail"});
    for (draft, version) in [
        ("drafts.post8", "drafts.post8"),
        ("drafts.a", "versions.r.a"),
    ] {
        let both = json!({"actionType": "sanity.action.document.edit", "draftId": draft,
            "versionId": version, "publishedId": "post8", "patch": {"set": {"count": 3}}});
        let (status, answer) = act(&server, "t", json!([ok, both])).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(
            answer,
            bad_request("action index 1: only one of \"versionId\" and \"draftId\" can be set")
        );
    }
}

/// A refused target names the field the client sent: `versionId` for an
/// edit that used it (the hosted pattern of `version-discard`; unrecorded
/// for edit).
#[sqlx::test]
async fn a_refused_target_names_the_field_sent(pool: PgPoolOptions, connect: PgConnectOptions) {
    let server = server(store(pool, &connect, &[]).await).await;
    for (key, name) in [("draftId", "draftId"), ("versionId", "versionId")] {
        let edit = json!({"actionType": "sanity.action.document.edit", key: "post3",
            "publishedId": "post3", "patch": {"set": {"count": 1}}});
        let (status, answer) = act(&server, "t", json!([edit])).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let text = format!(
            "action index 0: \"{name}\" must be prefixed with either \"drafts.\" or \"versions.{{bundleId}}\""
        );
        assert_eq!(answer, bad_request(&text));
    }
}
